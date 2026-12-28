use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use vcue_model::{ColorSpace, LatentGrid, MicroSegment, RoiBox, SegmentStatus};

static E2E_SERIAL: Mutex<()> = Mutex::new(());
use vcue_splice::{
    apply_rgb_gain_bias, compute_psnr_db, execute_one_take_repair_on_ledger,
    feathered_mask_from_roi_box, find_ffmpeg_bin, plan_one_take_repair, read_process_rss_kib,
    read_rgb_png, resolve_ledger_frame_path, run_extract_bt709_png_ledger,
    run_generate_synthetic_test_mp4, write_rgb_png, BridgeSource, BridgeWorkflowKind,
    ColorGainBias, FrameRingBuffer, RepairExecutionConfig, RepairRequest, RgbFrame,
    DEFAULT_RING_MAX_BYTES, MIN_SEAM_PSNR_DB,
};

fn e2e_work_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("splice_e2e_test").join(case);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create e2e work dir");
    dir
}

fn make_segment(duration_frames: u32, ledger_dir: &PathBuf) -> MicroSegment {
    MicroSegment {
        id: "seg_e2e_01".to_string(),
        scene_id: "sc_01".to_string(),
        shot_id: "sh_01".to_string(),
        order: 0,
        start_frame: 0,
        duration_frames,
        render_frames: duration_frames + 21,
        head_trim_frames: 9,
        grid: LatentGrid::H3,
        audio_cue_ids: vec![],
        character_ids: vec![],
        active_views: vec![],
        color_space: ColorSpace::Bt709,
        png_ledger_dir: Some(ledger_dir.display().to_string()),
        png_ledger: vec![],
        must_review: false,
        status: SegmentStatus::NeedsRepair,
        repairs: vec![],
    }
}

#[test]
fn ring_buffer_enforces_frame_and_byte_ceilings_and_nearest_prior_clean() {
    let _guard = E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // 1. Frame-count eviction ceiling
    let mut small = FrameRingBuffer::new(4, 1024 * 1024);
    for idx in 10..18u32 {
        let val = (idx as u8).saturating_mul(10);
        small.push(idx, RgbFrame::filled(16, 16, [val, val, val]));
        assert!(small.len() <= 4);
    }
    assert_eq!(small.frame_indices(), vec![14, 15, 16, 17]);
    assert!(small.get(10).is_none());
    assert!(small.get(15).is_some());

    // Nearest prior clean with min_margin=2 before target=17 -> frame 15
    let (prior_idx, prior_frame) = small.nearest_prior_clean(17, 2).expect("prior frame");
    assert_eq!(prior_idx, 15);
    assert_eq!(prior_frame.get_rgb(0, 0), [150, 150, 150]);

    // Target too early for margin -> None
    assert!(small.nearest_prior_clean(15, 2).is_none());

    // 2. Hard 32 MiB byte ceiling at full VCUE 1344x768 RGB24 (~3.1 MiB/frame -> max 10 frames)
    let mut hd_ring = FrameRingBuffer::default();
    assert_eq!(hd_ring.max_bytes(), DEFAULT_RING_MAX_BYTES);
    for idx in 0..14u32 {
        let frame = RgbFrame::filled(1344, 768, [idx as u8, 128, 64]);
        hd_ring.push(idx, frame);
        assert!(
            hd_ring.estimated_bytes() <= DEFAULT_RING_MAX_BYTES,
            "ring bytes {} exceeded 32 MiB ceiling",
            hd_ring.estimated_bytes()
        );
    }
    assert_eq!(hd_ring.len(), 10);
    assert!(hd_ring.get(0).is_none());
    assert!(hd_ring.get(13).is_some());
    assert!(hd_ring.peak_bytes() <= DEFAULT_RING_MAX_BYTES);
}

#[test]
fn e2e_ffmpeg_one_take_repair_bt709_ledger_and_rss_budget() {
    let _guard = E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("full_640x360_96f");

    let input_mp4 = work.join("synthetic_source.mp4");
    let source_ledger = work.join("source_ledger");
    let bridge_ledger = work.join("bridge_ledger");
    let output_ledger = work.join("repaired_ledger");
    let output_mp4 = work.join("repaired_output.mp4");
    let verify_ledger = work.join("verify_reextract");

    // 1. Generate 4s @ 24fps (96 frames) synthetic BT.709 MP4 via external ffmpeg
    run_generate_synthetic_test_mp4(&ffmpeg, &input_mp4, 640, 360, 24, 4)
        .expect("generate synthetic test MP4");
    assert!(fs::metadata(&input_mp4).unwrap().len() > 0);

    // 2. Extract to lossless BT.709 PNG ledger
    let extracted = run_extract_bt709_png_ledger(&ffmpeg, &input_mp4, &source_ledger, 24)
        .expect("extract BT.709 PNG ledger");
    assert_eq!(extracted.len(), 96, "4s @ 24fps must extract 96 frames");

    // 3. Plan one-take repair over defect frames 30..62 -> prior_clean=26, next_keyframe=66
    let seg = make_segment(96, &source_ledger);
    let plan = plan_one_take_repair(
        &seg,
        &RepairRequest {
            repair_id: "rep_e2e_01".to_string(),
            defect_start_frame: 30,
            defect_end_frame: 62,
            anchor_margin_frames: 4,
            overlap_frames: 16,
            bridge_workflow: BridgeWorkflowKind::Flf2v,
            roi_crop: None,
            reason: "E2E synthetic exposure-shifted bridge seam test".to_string(),
        },
    )
    .expect("plan repair");
    assert_eq!(plan.repair_record.prior_clean_frame, 26);
    assert_eq!(plan.repair_record.next_keyframe, 66);

    // 4. Decode bounded window around prior_clean via FrameRingBuffer
    let ring = FrameRingBuffer::load_window_from_png_ledger(
        &source_ledger,
        plan.repair_record.prior_clean_frame,
        4,
        4,
        DEFAULT_RING_MAX_BYTES,
    )
    .expect("load ring window");
    assert!(ring.estimated_bytes() <= DEFAULT_RING_MAX_BYTES);
    let (found_prior, _) = ring
        .nearest_prior_clean(30, 4)
        .expect("nearest prior clean frame");
    assert_eq!(found_prior, 26);
    drop(ring);

    // 5. Simulate a bridge one-take spanning [26..=66] with subtle exposure + warm tint shift
    //    (+6 R, +5 G, +3 B brightness shift + gentle gain drift) so raw PSNR < 38 dB.
    fs::create_dir_all(&bridge_ledger).expect("create bridge dir");
    let shift = ColorGainBias {
        gain: [0.97, 0.99, 0.96],
        bias: [6.0, 5.0, 3.0],
    };
    let prior = plan.repair_record.prior_clean_frame;
    let next_kf = plan.repair_record.next_keyframe;
    let mut raw_entry_psnr = 0.0f64;
    for (rel, timeline_idx) in (prior..=next_kf).enumerate() {
        let src_path =
            resolve_ledger_frame_path(&source_ledger, timeline_idx).expect("source frame path");
        let src_frame = read_rgb_png(&src_path).expect("read source frame");
        let shifted = apply_rgb_gain_bias(&src_frame, &shift);
        if rel == 0 {
            raw_entry_psnr = compute_psnr_db(&src_frame, &shifted).expect("raw psnr");
        }
        let dst_path = bridge_ledger.join(format!("frame_{:06}.png", rel));
        write_rgb_png(&dst_path, &shifted).expect("write bridge frame");
    }
    assert!(
        raw_entry_psnr < MIN_SEAM_PSNR_DB,
        "simulated bridge exposure shift should start below 38 dB (got {:.2} dB)",
        raw_entry_psnr
    );

    // 6. Execute full E2E one-take repair on ledger and assemble final BT.709 MP4
    let cfg = RepairExecutionConfig::with_defaults(
        ffmpeg.clone(),
        source_ledger.clone(),
        BridgeSource::PngLedgerDir(bridge_ledger.clone()),
        output_ledger.clone(),
        output_mp4.clone(),
    );
    let result = execute_one_take_repair_on_ledger(&plan, &cfg).expect("execute repair E2E");

    assert_eq!(result.prior_clean_frame, 26);
    assert_eq!(result.next_keyframe, 66);
    assert_eq!(result.overlap_frames, 16);
    assert_eq!(result.output_frame_count, 96);
    assert!(result.ring_buffer_peak_bytes <= DEFAULT_RING_MAX_BYTES);
    assert!(
        result.entry_seam_psnr_db >= MIN_SEAM_PSNR_DB,
        "entry seam PSNR {:.2} dB < 38.0 dB",
        result.entry_seam_psnr_db
    );
    assert!(
        result.exit_seam_psnr_db >= MIN_SEAM_PSNR_DB,
        "exit seam PSNR {:.2} dB < 38.0 dB",
        result.exit_seam_psnr_db
    );
    assert!(result.seam_psnr_db >= MIN_SEAM_PSNR_DB);
    assert!(result.prior_clean_anchor_png.is_file());
    assert!(result.next_keyframe_anchor_png.is_file());
    assert!(fs::metadata(&result.output_mp4).unwrap().len() > 0);

    // 7. Re-read final assembled MP4 via external ffmpeg to confirm valid BT.709 output
    let reextracted = run_extract_bt709_png_ledger(&ffmpeg, &result.output_mp4, &verify_ledger, 24)
        .expect("re-extract assembled MP4");
    assert_eq!(reextracted.len(), 96);

    // 8. Verify process VmRSS <= 100 MiB
    let rss_kib = read_process_rss_kib();
    let rss_mib = rss_kib as f64 / 1024.0;
    println!(
        "[E2E 640x360] raw_entry_psnr={:.2} dB -> entry_psnr={:.2} dB, exit_psnr={:.2} dB, seam_psnr={:.2} dB | ring_peak={} bytes ({:.2} MiB) | rss={:.2} MiB",
        raw_entry_psnr,
        result.entry_seam_psnr_db,
        result.exit_seam_psnr_db,
        result.seam_psnr_db,
        result.ring_buffer_peak_bytes,
        result.ring_buffer_peak_bytes as f64 / (1024.0 * 1024.0),
        rss_mib
    );
    assert!(
        rss_kib <= 100 * 1024,
        "process VmRSS {:.2} MiB exceeded 100 MiB budget",
        rss_mib
    );
}

#[test]
fn e2e_ffmpeg_roi_crop_pixel_lock_and_streaming_verification() {
    let _guard = E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("roi_pixel_lock_160x120");

    // ROI crop E2E verifying bit-exact mask == 0 pixel lock on assembled BT.709 ledger
    let roi_mp4 = work.join("roi_src.mp4");
    let roi_src_ledger = work.join("roi_src_ledger");
    let roi_bridge_ledger = work.join("roi_bridge_ledger");
    let roi_out_ledger = work.join("roi_out_ledger");
    let roi_out_mp4 = work.join("roi_out.mp4");

    run_generate_synthetic_test_mp4(&ffmpeg, &roi_mp4, 160, 120, 24, 2)
        .expect("generate roi source mp4");
    let roi_frames = run_extract_bt709_png_ledger(&ffmpeg, &roi_mp4, &roi_src_ledger, 24)
        .expect("extract roi source ledger");
    assert_eq!(roi_frames.len(), 48);

    let roi = RoiBox {
        x: 48,
        y: 28,
        width: 64,
        height: 64,
    };
    let seg = make_segment(48, &roi_src_ledger);
    let plan = plan_one_take_repair(
        &seg,
        &RepairRequest {
            repair_id: "rep_roi_01".to_string(),
            defect_start_frame: 14,
            defect_end_frame: 26,
            anchor_margin_frames: 4,
            overlap_frames: 15,
            bridge_workflow: BridgeWorkflowKind::Vace,
            roi_crop: Some(roi),
            reason: "ROI local hand repair with strict mask==0 pixel lock".to_string(),
        },
    )
    .expect("plan roi repair");

    fs::create_dir_all(&roi_bridge_ledger).expect("create roi bridge dir");
    let shift = ColorGainBias {
        gain: [1.0, 1.0, 1.0],
        bias: [6.0, 4.0, 2.0],
    };
    let prior = plan.repair_record.prior_clean_frame;
    let next_kf = plan.repair_record.next_keyframe;
    for (rel, idx) in (prior..=next_kf).enumerate() {
        let p = resolve_ledger_frame_path(&roi_src_ledger, idx).expect("src frame");
        let mut f = read_rgb_png(&p).expect("read roi src");
        f = apply_rgb_gain_bias(&f, &shift);
        // Inject visible repair change inside center of ROI
        for y in 44..76 {
            for x in 64..96 {
                f.set_rgb(x, y, [215, 190, 165]);
            }
        }
        write_rgb_png(&roi_bridge_ledger.join(format!("frame_{:06}.png", rel)), &f)
            .expect("write roi bridge frame");
    }

    let mut cfg = RepairExecutionConfig::with_defaults(
        ffmpeg.clone(),
        roi_src_ledger.clone(),
        BridgeSource::PngLedgerDir(roi_bridge_ledger),
        roi_out_ledger.clone(),
        roi_out_mp4,
    );
    // Center ROI intentionally diverges from source, so boundary PSNR reflects ROI edit;
    // disable whole-frame PSNR gate here while strictly enforcing mask==0 pixel lock.
    cfg.enforce_min_seam_psnr = false;
    let roi_res = execute_one_take_repair_on_ledger(&plan, &cfg).expect("execute roi repair");
    assert!(roi_res.roi_pixel_lock_verified);
    assert_eq!(roi_res.output_frame_count, 48);
    assert!(fs::metadata(&roi_res.output_mp4).unwrap().len() > 0);

    // Verify bit-exact mask == 0 pixel lock on a mid-span output PNG frame
    let mid_idx = (prior + next_kf) / 2;
    let src_mid = read_rgb_png(&roi_src_ledger.join(format!("frame_{:06}.png", mid_idx))).unwrap();
    let out_mid = read_rgb_png(&roi_out_ledger.join(format!("frame_{:06}.png", mid_idx))).unwrap();
    let mask = feathered_mask_from_roi_box(160, 120, roi, 8);
    let mut locked_diffs = 0usize;
    for y in 0..120u32 {
        for x in 0..160u32 {
            if mask.get(x, y) == 0 && src_mid.get_rgb(x, y) != out_mid.get_rgb(x, y) {
                locked_diffs += 1;
            }
        }
    }
    assert_eq!(locked_diffs, 0, "all mask==0 pixels must be bit-exact");

    let rss_kib = read_process_rss_kib();
    let rss_mib = rss_kib as f64 / 1024.0;
    println!(
        "[E2E ROI 160x120] locked_diffs={} | ring_peak={} bytes | rss={:.2} MiB",
        locked_diffs, roi_res.ring_buffer_peak_bytes, rss_mib
    );
    assert!(
        rss_kib <= 100 * 1024,
        "ROI E2E process VmRSS {:.2} MiB exceeded 100 MiB budget",
        rss_mib
    );
}
