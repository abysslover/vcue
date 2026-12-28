use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use vcue_splice::{
    decode_proxy_window, find_ffmpeg_bin, probe_video_info, read_process_hwm_kib,
    read_process_rss_kib, read_rgb_png, splice_repair_candidate_mp4,
    synthesize_four_view_sheet_pngs, synthesize_keyframe_png, synthesize_repair_bridge_mp4,
    synthesize_shot_mp4, SpanSpliceRequest, SpliceBranch, SynthTierStyle, SynthVisualSpec,
    DEFAULT_PROXY_RING_MAX_BYTES, MAX_SEAM_LUMA_DRIFT, MAX_SEAM_MOTION_DIVERGENCE,
    MIN_SEAM_PSNR_DB,
};

static SYNTH_E2E_SERIAL: Mutex<()> = Mutex::new(());

fn synth_work_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("vcue_splice_synth_e2e").join(case);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create synth e2e work dir");
    dir
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn assert_bt709_tags(ffmpeg_bin: &Path, mp4_path: &Path) {
    let ffprobe = ffmpeg_bin.with_file_name("ffprobe");
    if !ffprobe.is_file() {
        return;
    }
    let out = Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=color_space,color_primaries,color_transfer,pix_fmt",
            "-of",
            "default=nw=1",
        ])
        .arg(mp4_path)
        .output()
        .expect("run ffprobe for bt709 verification");
    assert!(out.status.success(), "ffprobe failed on {:?}", mp4_path);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("color_space=bt709"),
        "expected color_space=bt709 in:\n{text}"
    );
    assert!(
        text.contains("color_primaries=bt709"),
        "expected color_primaries=bt709 in:\n{text}"
    );
    assert!(
        text.contains("color_transfer=bt709"),
        "expected color_transfer=bt709 in:\n{text}"
    );
    assert!(
        text.contains("pix_fmt=yuv420p"),
        "expected pix_fmt=yuv420p in:\n{text}"
    );
}

#[test]
fn synth_four_view_sheet_pngs_are_valid_deterministic_and_distinct() {
    let _guard = SYNTH_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let work = synth_work_dir("four_view_sheet");

    let paths_a = synthesize_four_view_sheet_pngs(
        &work.join("standard_a"),
        "hero",
        42,
        SynthTierStyle::Standard,
    )
    .expect("synthesize standard 4-view sheet");
    let paths_b = synthesize_four_view_sheet_pngs(
        &work.join("standard_b"),
        "hero",
        42,
        SynthTierStyle::Standard,
    )
    .expect("synthesize deterministic repeat 4-view sheet");
    let paths_hl = synthesize_four_view_sheet_pngs(
        &work.join("highlight"),
        "hero",
        42,
        SynthTierStyle::Highlight,
    )
    .expect("synthesize highlight 4-view sheet");
    let paths_other_seed = synthesize_four_view_sheet_pngs(
        &work.join("seed_99"),
        "hero",
        99,
        SynthTierStyle::Standard,
    )
    .expect("synthesize alternate seed 4-view sheet");

    let mut hashes = BTreeSet::new();
    for (p_a, p_b) in [
        (&paths_a.front, &paths_b.front),
        (&paths_a.left, &paths_b.left),
        (&paths_a.right, &paths_b.right),
        (&paths_a.back, &paths_b.back),
    ] {
        assert!(p_a.is_file(), "missing sheet PNG {:?}", p_a);
        let fa = read_rgb_png(p_a).expect("decode sheet PNG A");
        let fb = read_rgb_png(p_b).expect("decode sheet PNG B");
        assert_eq!(fa.width, 256);
        assert_eq!(fa.height, 256);
        assert_eq!(fa.pixels, fb.pixels, "same seed+tier must be bit-exact deterministic");
        hashes.insert(fnv1a_64(&fa.pixels));
    }
    assert_eq!(
        hashes.len(),
        4,
        "front/left/right/back views must all have distinct pixel hashes"
    );

    let f_std = read_rgb_png(&paths_a.front).unwrap();
    let f_hl = read_rgb_png(&paths_hl.front).unwrap();
    let f_s99 = read_rgb_png(&paths_other_seed.front).unwrap();
    assert_ne!(f_std.pixels, f_hl.pixels, "tier styles must differ visually");
    assert_ne!(f_std.pixels, f_s99.pixels, "different seeds must differ visually");
}

#[test]
fn synth_keyframe_png_renders_requested_dimensions_and_tiers() {
    let _guard = SYNTH_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let work = synth_work_dir("keyframe_png");

    let kf_draft = work.join("kf_draft.png");
    let kf_std = work.join("kf_std.png");
    let kf_hl = work.join("kf_hl.png");

    synthesize_keyframe_png(&kf_draft, 672, 384, 777, SynthTierStyle::Draft)
        .expect("synthesize draft keyframe");
    synthesize_keyframe_png(&kf_std, 672, 384, 777, SynthTierStyle::Standard)
        .expect("synthesize standard keyframe");
    synthesize_keyframe_png(&kf_hl, 672, 384, 777, SynthTierStyle::Highlight)
        .expect("synthesize highlight keyframe");

    let fd = read_rgb_png(&kf_draft).unwrap();
    let fs = read_rgb_png(&kf_std).unwrap();
    let fh = read_rgb_png(&kf_hl).unwrap();
    for f in [&fd, &fs, &fh] {
        assert_eq!(f.width, 672);
        assert_eq!(f.height, 384);
    }
    let hashes: BTreeSet<u64> = [
        fnv1a_64(&fd.pixels),
        fnv1a_64(&fs.pixels),
        fnv1a_64(&fh.pixels),
    ]
    .into_iter()
    .collect();
    assert_eq!(hashes.len(), 3, "Draft/Standard/Highlight keyframes must all differ");
}

#[test]
fn synth_shot_mp4_draft_standard_highlight_valid_bt709_and_animated() {
    let _guard = SYNTH_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg must be available");
    let work = synth_work_dir("shot_mp4_tiers");

    let mut tier_first_frame_hashes = BTreeSet::new();
    for (name, tier) in [
        ("draft", SynthTierStyle::Draft),
        ("standard", SynthTierStyle::Standard),
        ("highlight", SynthTierStyle::Highlight),
    ] {
        let out_mp4 = work.join(format!("shot_{name}.mp4"));
        let spec = SynthVisualSpec::new(
            256,
            144,
            24,
            10,
            2026,
            tier,
            format!("SHOT-01-{name}"),
        );
        synthesize_shot_mp4(&out_mp4, &spec).expect("synthesize shot MP4");

        let info = probe_video_info(&ffmpeg, &out_mp4).expect("probe synthesized shot");
        assert_eq!(info.width, 256);
        assert_eq!(info.height, 144);
        assert!((info.fps - 24.0).abs() < 0.05, "fps={}", info.fps);
        assert_eq!(info.frame_count, 10);
        assert_bt709_tags(&ffmpeg, &out_mp4);

        let win = decode_proxy_window(
            &ffmpeg,
            &out_mp4,
            24,
            0,
            8,
            128,
            72,
            DEFAULT_PROXY_RING_MAX_BYTES,
        )
        .expect("decode synthesized shot window");
        let f0 = win.ring.get(0).expect("frame 0");
        let f7 = win.ring.get(7).expect("frame 7");
        assert_ne!(
            f0.pixels, f7.pixels,
            "synthesized {name} shot must have genuine frame-to-frame motion"
        );
        tier_first_frame_hashes.insert(fnv1a_64(&f0.pixels));
    }

    assert_eq!(
        tier_first_frame_hashes.len(),
        3,
        "Draft, Standard, and Highlight shots must be visually distinct"
    );
}

#[test]
fn synth_repair_bridge_passes_full_overlap_seam_splice_for_keep_after_and_regen_to_cut() {
    let _guard = SYNTH_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg must be available");
    let work = synth_work_dir("repair_bridge_e2e");

    // 1. Synthesize a 48-frame BT.709 base shot at 256x144
    let base_mp4 = work.join("base_48f.mp4");
    let base_spec = SynthVisualSpec::new(
        256,
        144,
        24,
        48,
        1337,
        SynthTierStyle::Standard,
        "BASE-SHOT",
    );
    synthesize_shot_mp4(&base_mp4, &base_spec).expect("synthesize base shot MP4");
    let base_info = probe_video_info(&ffmpeg, &base_mp4).expect("probe base shot");
    assert_eq!(base_info.frame_count, 48);

    // 2. KeepAfter bridge: repair span [4..42) = 38 frames, overlap = 16, grid-snapped to 40 frames
    let bridge_keep_a = work.join("bridge_keep_seed1.mp4");
    synthesize_repair_bridge_mp4(
        &base_mp4,
        4,
        Some(42),
        40,
        16,
        101,
        SynthTierStyle::Highlight,
        &bridge_keep_a,
    )
    .expect("synthesize KeepAfter bridge seed 101");

    let bridge_keep_b = work.join("bridge_keep_seed2.mp4");
    synthesize_repair_bridge_mp4(
        &base_mp4,
        4,
        Some(42),
        40,
        16,
        202,
        SynthTierStyle::Highlight,
        &bridge_keep_b,
    )
    .expect("synthesize KeepAfter bridge seed 202");

    let info_ka = probe_video_info(&ffmpeg, &bridge_keep_a).expect("probe bridge_keep_a");
    assert_eq!(info_ka.frame_count, 40);
    assert_bt709_tags(&ffmpeg, &bridge_keep_a);

    // Verify different seeds produce genuinely distinct interior bridge frames
    let win_ka = decode_proxy_window(
        &ffmpeg,
        &bridge_keep_a,
        24,
        18,
        2,
        128,
        72,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode bridge_keep_a interior");
    let win_kb = decode_proxy_window(
        &ffmpeg,
        &bridge_keep_b,
        24,
        18,
        2,
        128,
        72,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode bridge_keep_b interior");
    assert_ne!(
        win_ka.ring.get(18).unwrap().pixels,
        win_kb.ring.get(18).unwrap().pixels,
        "different repair seeds must yield distinct interior frames"
    );
    drop(win_ka);
    drop(win_kb);

    // Splice KeepAfter bridge into full shot and require BOTH entry & exit seams to PASS
    let keep_out = work.join("spliced_keep_after.mp4");
    let keep_res = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_mp4.clone(),
            bridge_video: bridge_keep_a,
            work_dir: work.join("work_keep"),
            out_video: keep_out.clone(),
            fps: 24,
            total_shot_frames: 48,
            before_frame: 4,
            branch: SpliceBranch::KeepAfter { after_frame: 42 },
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
    )
    .expect("splice KeepAfter repair bridge must pass full-overlap seam verification");

    assert_eq!(keep_res.out_frame_count, 48);
    assert!(keep_res.entry_seam.passed);
    assert!(keep_res.entry_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    assert!(keep_res.entry_seam.max_motion_divergence <= MAX_SEAM_MOTION_DIVERGENCE);
    assert!(keep_res.entry_seam.max_luma_drift <= MAX_SEAM_LUMA_DRIFT);
    let exit_seam = keep_res
        .exit_seam
        .as_ref()
        .expect("KeepAfter must return exit_seam verification");
    assert!(exit_seam.passed);
    assert!(exit_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    assert!(exit_seam.max_motion_divergence <= MAX_SEAM_MOTION_DIVERGENCE);
    assert!(exit_seam.max_luma_drift <= MAX_SEAM_LUMA_DRIFT);
    assert_bt709_tags(&ffmpeg, &keep_out);

    // 3. RegenerateToCut bridge: repair [24..48) = 24 frames, overlap = 16
    let bridge_cut = work.join("bridge_regen_cut.mp4");
    synthesize_repair_bridge_mp4(
        &base_mp4,
        24,
        None,
        24,
        16,
        303,
        SynthTierStyle::Standard,
        &bridge_cut,
    )
    .expect("synthesize RegenerateToCut bridge");

    let cut_out = work.join("spliced_regen_to_cut.mp4");
    let cut_res = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_mp4,
            bridge_video: bridge_cut,
            work_dir: work.join("work_cut"),
            out_video: cut_out.clone(),
            fps: 24,
            total_shot_frames: 48,
            before_frame: 24,
            branch: SpliceBranch::RegenerateToCut,
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
    )
    .expect("splice RegenerateToCut bridge must pass entry full-overlap verification");

    assert_eq!(cut_res.out_frame_count, 48);
    assert!(cut_res.entry_seam.passed);
    assert!(cut_res.entry_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    assert!(cut_res.entry_seam.max_motion_divergence <= MAX_SEAM_MOTION_DIVERGENCE);
    assert!(cut_res.entry_seam.max_luma_drift <= MAX_SEAM_LUMA_DRIFT);
    assert!(cut_res.exit_seam.is_none());
    assert_bt709_tags(&ffmpeg, &cut_out);

    let rss_kib = read_process_rss_kib();
    let hwm_kib = read_process_hwm_kib();
    assert!(
        rss_kib <= 100 * 1024,
        "process RSS {:.2} MiB exceeded 100 MiB",
        rss_kib as f64 / 1024.0
    );

    println!(
        "[SYNTH BRIDGE E2E] KeepAfter entry_psnr={:.2}dB(mdiv={:.2},luma={:.2}) exit_psnr={:.2}dB(mdiv={:.2},luma={:.2}) | RegenToCut entry_psnr={:.2}dB | VmRSS={:.2} MiB VmHWM={:.2} MiB",
        keep_res.entry_seam.min_overlap_psnr_db,
        keep_res.entry_seam.max_motion_divergence,
        keep_res.entry_seam.max_luma_drift,
        exit_seam.min_overlap_psnr_db,
        exit_seam.max_motion_divergence,
        exit_seam.max_luma_drift,
        cut_res.entry_seam.min_overlap_psnr_db,
        rss_kib as f64 / 1024.0,
        hwm_kib as f64 / 1024.0
    );
}
