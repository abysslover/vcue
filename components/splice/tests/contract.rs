use vcue_grid::is_valid_grid;
use vcue_model::{ColorSpace, LatentGrid, MicroSegment, RoiBox, SegmentStatus};
use vcue_splice::{
    blend_seam_overlap, build_assemble_bt709_ledger_cmd, build_extract_bt709_png_ledger_cmd,
    composite_roi_laplacian, plan_one_take_repair, plan_one_take_repair_timeline,
    timeline_to_local_repair_range, verify_seam_overlap, BridgeWorkflowKind, RepairRequest,
    RgbFrame, RoiMask, SpliceError, MAX_SEAM_MOTION_DIVERGENCE, MIN_SEAM_PSNR_DB,
};

fn sample_segment(grid: LatentGrid) -> MicroSegment {
    MicroSegment {
        id: "seg_001".to_string(),
        scene_id: "sc_01".to_string(),
        shot_id: "sh_01".to_string(),
        order: 0,
        start_frame: 0,
        duration_frames: 120,
        render_frames: 141,
        head_trim_frames: 9,
        grid,
        audio_cue_ids: vec![],
        character_ids: vec![],
        active_views: vec![],
        color_space: ColorSpace::Bt709,
        png_ledger_dir: Some("private/ledger/seg_001".to_string()),
        png_ledger: vec![],
        must_review: false,
        status: SegmentStatus::NeedsRepair,
        repairs: vec![],
    }
}

fn gradient_frame(w: u32, h: u32, gain: f32, bias: f32) -> RgbFrame {
    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let r = (40.0 + (x as f32 / w as f32) * 120.0) * gain + bias;
            let g = (50.0 + (y as f32 / h as f32) * 110.0) * gain + bias;
            let b = (60.0 + ((x + y) as f32 / (w + h) as f32) * 100.0) * gain + bias;
            pixels.push(r.round().clamp(0.0, 255.0) as u8);
            pixels.push(g.round().clamp(0.0, 255.0) as u8);
            pixels.push(b.round().clamp(0.0, 255.0) as u8);
        }
    }
    RgbFrame::new(w, h, pixels).unwrap()
}

#[test]
fn one_take_repair_plan_snaps_h3_and_wan_grids() {
    for grid in [LatentGrid::H3, LatentGrid::Wan] {
        let seg = sample_segment(grid);
        let plan = plan_one_take_repair(
            &seg,
            &RepairRequest {
                repair_id: "rep_01".to_string(),
                defect_start_frame: 48,
                defect_end_frame: 72,
                anchor_margin_frames: 4,
                overlap_frames: 16,
                bridge_workflow: BridgeWorkflowKind::Flf2v,
                roi_crop: Some(RoiBox {
                    x: 100,
                    y: 80,
                    width: 256,
                    height: 256,
                }),
                reason: "hand artifact in frames 48..72".to_string(),
            },
        )
        .unwrap();

        assert_eq!(plan.repair_record.prior_clean_frame, 44);
        assert_eq!(plan.repair_record.next_keyframe, 76);
        assert_eq!(plan.repair_record.splice_span, [44, 76]);
        assert_eq!(plan.repair_record.overlap_frames, 16);
        assert!(is_valid_grid(plan.bridge_render_frames, grid));
        assert!(plan.bridge_render_frames >= plan.bridge_content_frames + plan.head_trim_frames);
        assert_eq!(plan.steps.len(), 4);
    }

    // Invalid overlap outside 15..=24 rejected, while H3 22f (=17+5) and 24f accepted
    let seg = sample_segment(LatentGrid::H3);
    for valid_overlap in [15u32, 22, 24] {
        let ok_plan = plan_one_take_repair(
            &seg,
            &RepairRequest {
                repair_id: format!("rep_ok_{valid_overlap}"),
                defect_start_frame: 20,
                defect_end_frame: 60,
                anchor_margin_frames: 4,
                overlap_frames: valid_overlap,
                bridge_workflow: BridgeWorkflowKind::Flf2v,
                roi_crop: None,
                reason: "valid engine-profile overlap".to_string(),
            },
        )
        .expect("overlap in 15..=24 must be accepted");
        assert_eq!(ok_plan.repair_record.overlap_frames, valid_overlap);
    }

    for bad_overlap in [8u32, 14, 25] {
        let err = plan_one_take_repair(
            &seg,
            &RepairRequest {
                repair_id: format!("rep_bad_{bad_overlap}"),
                defect_start_frame: 20,
                defect_end_frame: 40,
                anchor_margin_frames: 2,
                overlap_frames: bad_overlap,
                bridge_workflow: BridgeWorkflowKind::Vace,
                roi_crop: None,
                reason: "bad overlap".to_string(),
            },
        );
        assert!(matches!(err, Err(SpliceError::InvalidOverlap(v)) if v == bad_overlap as usize));
    }
}

#[test]
fn seam_overlap_gain_bias_lifts_psnr_above_38db_and_rejects_corrupted_seam() {
    let base = gradient_frame(64, 48, 1.0, 0.0);
    // Incoming bridge take has a strong exposure/tint shift (gain 0.85, bias -18) -> raw PSNR < 20 dB
    let shifted = gradient_frame(64, 48, 0.85, -18.0);
    let tail = vec![base.clone(); 16];
    let head = vec![shifted; 16];

    let res = blend_seam_overlap(&tail, &head, 16).unwrap();
    assert_eq!(res.blended_frames.len(), 16);
    assert!(
        res.verification.raw_boundary_psnr_db < 30.0,
        "raw mismatch should start below 30 dB: {}",
        res.verification.raw_boundary_psnr_db
    );
    assert!(
        res.verification.matched_boundary_psnr_db >= MIN_SEAM_PSNR_DB,
        "gain/bias match must reach >= 38 dB, got {:.2} dB",
        res.verification.matched_boundary_psnr_db
    );
    assert!(res.verification.passed);

    // Structurally corrupted/inverted seam CANNOT pass 38 dB
    let mut bad = base.clone();
    for (i, b) in bad.pixels.iter_mut().enumerate() {
        if i % 2 == 0 {
            *b = 255 - *b;
        }
    }
    let bad_res = blend_seam_overlap(&tail, &vec![bad; 16], 15).unwrap();
    assert!(!bad_res.verification.passed);
    assert!(bad_res.verification.matched_boundary_psnr_db < MIN_SEAM_PSNR_DB);
}

#[test]
fn laplacian_roi_composite_donut_match_and_bit_exact_pixel_lock() {
    let w = 64u32;
    let h = 64u32;
    let base = gradient_frame(w, h, 1.0, 0.0);
    // Patch has global exposure shift (+20 bias) and a bright feature inside the ROI center
    let mut patch = gradient_frame(w, h, 1.0, 20.0);
    for y in 24..40 {
        for x in 24..40 {
            patch.set_rgb(x, y, [210, 180, 150]);
        }
    }

    // Feathered mask centered on [20..44, 20..44]; strictly 0 outside
    let mut alpha = vec![0u8; (w * h) as usize];
    for y in 20..44 {
        for x in 20..44 {
            let dx = (x as i32 - 32).abs();
            let dy = (y as i32 - 32).abs();
            let d = dx.max(dy);
            let a = if d <= 8 {
                255
            } else {
                ((12 - d).max(0) * 60).min(255) as u8
            };
            alpha[(y * w + x) as usize] = a;
        }
    }
    let mask = RoiMask::new(w, h, alpha).unwrap();

    let res = composite_roi_laplacian(&base, &patch, &mask, 4).unwrap();
    assert!(res.report.passed);
    assert_eq!(res.report.locked_changed_pixels, 0);
    assert!(res.report.donut_ring_pixels > 0);
    // Donut bias should compensate ~ -20 bias shift on patch
    assert!(res.report.donut_gain_bias.bias[0] < -10.0);
    // Center ROI pixel should reflect composited patch (brighter than base)
    assert!(res.frame.get_rgb(32, 32)[0] > base.get_rgb(32, 32)[0] + 40);
}

#[test]
fn ffmpeg_bt709_pipe_commands_contain_color_flags() {
    let ext = build_extract_bt709_png_ledger_cmd("take.mp4", "ledger/frame_%06d.png", 24);
    assert_eq!(ext.program, "ffmpeg");
    assert!(ext.args.iter().any(|a| a.contains("bt709")));

    let asm = build_assemble_bt709_ledger_cmd(
        "ledger/frame_%06d.png",
        Some("master.wav"),
        "out.mp4",
        24,
        18,
    );
    assert_eq!(asm.program, "ffmpeg");
    assert!(asm.args.contains(&"-color_primaries".to_string()));
    assert!(asm.args.contains(&"bt709".to_string()));
    assert!(asm.args.contains(&"master.wav".to_string()));
}

#[test]
fn multi_segment_timeline_to_local_repair_contract() {
    let mut seg2 = sample_segment(LatentGrid::H3);
    seg2.id = "seg_002".to_string();
    seg2.order = 1;
    seg2.start_frame = 90;
    seg2.duration_frames = 107;
    seg2.png_ledger_dir = Some("private/ledger/seg_002".to_string());

    // Timeline frames 110..130 convert cleanly to segment-local 20..40
    let (local_s, local_e) = timeline_to_local_repair_range(&seg2, 110, 130).unwrap();
    assert_eq!((local_s, local_e), (20, 40));

    let plan = plan_one_take_repair_timeline(
        &seg2,
        &RepairRequest {
            repair_id: "rep_seg2_tl".to_string(),
            defect_start_frame: 110,
            defect_end_frame: 130,
            anchor_margin_frames: 4,
            overlap_frames: 16,
            bridge_workflow: BridgeWorkflowKind::Flf2v,
            roi_crop: None,
            reason: "timeline-addressed repair on segment 2".to_string(),
        },
    )
    .unwrap();
    // Output anchors & splice span MUST be segment-local
    assert_eq!(plan.repair_record.prior_clean_frame, 16);
    assert_eq!(plan.repair_record.next_keyframe, 44);
    assert_eq!(plan.repair_record.splice_span, [16, 44]);

    // Out-of-range timeline coordinates cleanly rejected
    assert!(matches!(
        timeline_to_local_repair_range(&seg2, 80, 110),
        Err(SpliceError::InvalidRepairRange(_))
    ));
    assert!(matches!(
        timeline_to_local_repair_range(&seg2, 180, 205),
        Err(SpliceError::InvalidRepairRange(_))
    ));
    assert!(matches!(
        timeline_to_local_repair_range(&seg2, 130, 110),
        Err(SpliceError::InvalidRepairRange(_))
    ));

    // Passing timeline-absolute frames directly to segment-local plan_one_take_repair fails clearly
    let err = plan_one_take_repair(
        &seg2,
        &RepairRequest {
            repair_id: "rep_seg2_wrong_coord".to_string(),
            defect_start_frame: 110,
            defect_end_frame: 130,
            anchor_margin_frames: 4,
            overlap_frames: 16,
            bridge_workflow: BridgeWorkflowKind::Flf2v,
            roi_crop: None,
            reason: "wrong coordinate space".to_string(),
        },
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("segment-local") && msg.contains("107"),
        "expected clear segment-local coordinate diagnostic, got: {msg}"
    );
}

#[test]
fn deceptive_frame0_identical_opposite_motion_overlap_must_fail() {
    let w = 64u32;
    let h = 48u32;
    let make_shifted_stripes = |shift_px: i32| -> RgbFrame {
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let sx = (x as i32 - shift_px).rem_euclid(w as i32) as u32;
                let stripe = if (sx / 8) % 2 == 0 { 220u8 } else { 30u8 };
                let g = ((y * 4) % 255) as u8;
                pixels.push(stripe);
                pixels.push(stripe.saturating_sub(g / 4));
                pixels.push(255 - stripe);
            }
        }
        RgbFrame::new(w, h, pixels).unwrap()
    };

    // Frame 0 is bit-identical (PSNR = inf), while frames 1..15 move in OPPOSITE directions
    let mut tail = Vec::with_capacity(16);
    let mut head = Vec::with_capacity(16);
    for i in 0..16i32 {
        tail.push(make_shifted_stripes(i * 2));
        head.push(make_shifted_stripes(-i * 2));
    }
    assert_eq!(tail[0], head[0], "frame 0 must be bit-identical");

    let ver = verify_seam_overlap(&tail, &head, 16).unwrap();
    assert!(ver.raw_boundary_psnr_db.is_infinite());
    assert!(!ver.passed, "diverging overlap must fail verification");
    assert!(
        ver.min_overlap_psnr_db < MIN_SEAM_PSNR_DB,
        "min_overlap_psnr_db ({:.2}) must drop below 38 dB",
        ver.min_overlap_psnr_db
    );
    assert_eq!(ver.matched_boundary_psnr_db, ver.min_overlap_psnr_db);
    assert!(
        ver.max_motion_divergence > MAX_SEAM_MOTION_DIVERGENCE,
        "opposite motion divergence ({:.2}) must exceed {:.1}",
        ver.max_motion_divergence,
        MAX_SEAM_MOTION_DIVERGENCE
    );

    let res = blend_seam_overlap(&tail, &head, 16).unwrap();
    assert!(!res.verification.passed);
    assert!(res.verification.min_overlap_psnr_db < MIN_SEAM_PSNR_DB);
    assert!(res.verification.max_motion_divergence > MAX_SEAM_MOTION_DIVERGENCE);
}

#[test]
fn engine_profile_overlap_supports_22f_h3_and_24f_max() {
    let base = gradient_frame(64, 48, 1.0, 0.0);
    let shifted = gradient_frame(64, 48, 0.90, -10.0);

    for overlap in [22usize, 24usize] {
        let tail = vec![base.clone(); overlap];
        let head = vec![shifted.clone(); overlap];
        let res = blend_seam_overlap(&tail, &head, overlap).expect("overlap 22/24 valid");
        assert_eq!(res.blended_frames.len(), overlap);
        assert_eq!(res.verification.overlap_frames, overlap);
        assert!(res.verification.passed);
        assert!(res.verification.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    }

    let tail25 = vec![base; 25];
    let head25 = vec![shifted; 25];
    let err = blend_seam_overlap(&tail25, &head25, 25);
    assert!(matches!(err, Err(SpliceError::InvalidOverlap(25))));
}

#[test]
fn preview_dimensions_for_source_preserves_hd_native_and_caps_4k() {
    use vcue_splice::{
        preview_dimensions_for_source, HD_PREVIEW_MAX_HEIGHT, HD_PREVIEW_MAX_WIDTH, PROXY_HEIGHT,
        PROXY_WIDTH,
    };
    assert_eq!(preview_dimensions_for_source(0, 0), (PROXY_WIDTH, PROXY_HEIGHT));
    assert_eq!(preview_dimensions_for_source(320, 180), (PROXY_WIDTH, PROXY_HEIGHT));
    assert_eq!(preview_dimensions_for_source(672, 384), (PROXY_WIDTH, PROXY_HEIGHT));
    assert_eq!(
        preview_dimensions_for_source(1344, 768),
        (HD_PREVIEW_MAX_WIDTH, HD_PREVIEW_MAX_HEIGHT)
    );
    assert_eq!(preview_dimensions_for_source(1280, 720), (1280, 720));
    let (w1080, h1080) = preview_dimensions_for_source(1920, 1080);
    assert_eq!(w1080, 1344);
    assert_eq!(h1080, 756);
    assert_eq!(w1080 % 2, 0);
    assert_eq!(h1080 % 2, 0);
}

#[test]
fn frame_mae_and_silent_first_last_bridge_planning() {
    use vcue_splice::{
        compute_frame_mae, detect_seam_mae_jumps, plan_silent_first_last_bridges,
        BoundaryMaeReport, BridgeSegmentSpec, SilentWindow,
    };

    let black = RgbFrame::filled(8, 8, [0, 0, 0]);
    let white = RgbFrame::filled(8, 8, [255, 255, 255]);
    let slightly_bright = RgbFrame::filled(8, 8, [6, 6, 6]);
    let other_dim = RgbFrame::filled(4, 4, [0, 0, 0]);

    assert_eq!(compute_frame_mae(&black, &black).unwrap(), 0.0);
    assert_eq!(compute_frame_mae(&black, &white).unwrap(), 255.0);
    assert!((compute_frame_mae(&black, &slightly_bright).unwrap() - 6.0).abs() < 1e-9);
    assert!(matches!(
        compute_frame_mae(&black, &other_dim),
        Err(SpliceError::DimensionMismatch { .. })
    ));

    let frames = vec![black.clone(), slightly_bright.clone(), white.clone()];
    let jumps = detect_seam_mae_jumps(&frames, 18.0);
    assert_eq!(jumps.len(), 1);
    assert_eq!(jumps[0].frame_before, 1);
    assert_eq!(jumps[0].frame_after, 2);
    assert!((jumps[0].mae - 249.0).abs() < 1e-9);

    let segs = vec![
        BridgeSegmentSpec {
            label: "a".to_string(),
            video_path: "/work/a.mp4".to_string(),
            frame_count: 24,
            fps: 24,
        },
        BridgeSegmentSpec {
            label: "b".to_string(),
            video_path: "/work/b.mp4".to_string(),
            frame_count: 24,
            fps: 24,
        },
        BridgeSegmentSpec {
            label: "c".to_string(),
            video_path: "/work/c.mp4".to_string(),
            frame_count: 24,
            fps: 24,
        },
    ];
    let reports = vec![
        BoundaryMaeReport {
            boundary_index: 0,
            seg_a_path: "/work/a.mp4".to_string(),
            seg_b_path: "/work/b.mp4".to_string(),
            seg_a_last_frame: 23,
            seg_b_first_frame: 0,
            mae: 4.5,
            threshold: 18.0,
            is_jump: false,
        },
        BoundaryMaeReport {
            boundary_index: 1,
            seg_a_path: "/work/b.mp4".to_string(),
            seg_b_path: "/work/c.mp4".to_string(),
            seg_a_last_frame: 23,
            seg_b_first_frame: 0,
            mae: 42.0,
            threshold: 18.0,
            is_jump: true,
        },
    ];
    let silent = vec![SilentWindow {
        start_frame: 23,
        end_frame: 25,
        reason: "pause".to_string(),
    }];
    let spans = plan_silent_first_last_bridges(&segs, &reports, &silent, "/work/anchors", LatentGrid::H3, 20);
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0].boundary_index, 0);
    assert!(spans[0].reason.contains("silent_window"));
    assert_eq!(spans[0].grid_bridge_frames, 22); // snapped up to H3 5 + 17*1
    assert_eq!(spans[1].boundary_index, 1);
    assert!(spans[1].reason.contains("mae_jump"));
    assert_eq!(spans[1].anchor_first_png, "/work/anchors/bridge_01_first.png");
    assert_eq!(spans[1].anchor_last_png, "/work/anchors/bridge_01_last.png");
    assert_eq!(spans[1].seg_a_trim_end, 23);
    assert_eq!(spans[1].seg_b_trim_start, 1);
    assert!(spans[1].silent_wav_required);
}
