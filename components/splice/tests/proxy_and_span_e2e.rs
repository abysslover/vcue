use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vcue_splice::{
    decode_proxy_window, extract_anchor_candidates, extract_anchor_candidates_with_in_frame,
    find_ffmpeg_bin, measure_playback_rss_profile, probe_video_info, run_command_cancellable,
    run_generate_synthetic_test_mp4, splice_repair_candidate_mp4,
    splice_repair_candidate_mp4_cancellable, splice_repair_candidate_mp4_with_options,
    ProxyDecoder, SpanSpliceRequest, SpliceBranch, SpliceError, DEFAULT_PROXY_RING_FRAMES,
    DEFAULT_PROXY_RING_MAX_BYTES, MIN_SEAM_PSNR_DB, PROXY_HEIGHT, PROXY_WIDTH,
};

static PROXY_E2E_SERIAL: Mutex<()> = Mutex::new(());

fn e2e_work_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("splice_proxy_span_e2e").join(case);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create e2e work dir");
    dir
}

/// Build a synthetic bridge MP4 derived from `[start_frame .. end_frame)` of `base_video`
/// with a controlled filter (e.g. subtle exposure/luma shift or negate for failure tests).
fn make_bridge_from_base(
    ffmpeg_bin: &Path,
    base_video: &Path,
    out_bridge: &Path,
    start_frame: u32,
    end_frame: u32,
    fps: u32,
    extra_vf: &str,
) {
    let count = end_frame - start_frame;
    let vf = if extra_vf.is_empty() {
        format!(
            "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        )
    } else {
        format!(
            "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,{extra_vf},setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        )
    };
    let status = Command::new(ffmpeg_bin)
        .args([
            "-y",
            "-v",
            "error",
            "-threads",
            "1",
            "-i",
        ])
        .arg(base_video)
        .args([
            "-vf",
            &vf,
            "-frames:v",
            &count.to_string(),
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-preset",
            "ultrafast",
            "-crf",
            "16",
            "-pix_fmt",
            "yuv420p",
            "-r",
            &fps.to_string(),
            "-fps_mode",
            "cfr",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
        ])
        .arg(out_bridge)
        .status()
        .expect("spawn ffmpeg for synthetic bridge");
    assert!(status.success(), "ffmpeg bridge generation failed");
}

#[test]
fn proxy_672x384_window_decode_and_playback_rss_under_100_mib() {
    let _guard = PROXY_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("proxy_672x384_rss");

    let video = work.join("shot_768x432_144f.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &video, 768, 432, 24, 6)
        .expect("generate 6s 768x432 test MP4");

    let info = probe_video_info(&ffmpeg, &video).expect("probe video info");
    assert_eq!(info.width, 768);
    assert_eq!(info.height, 432);
    assert!((info.fps - 24.0).abs() < 0.05, "fps={}", info.fps);
    assert_eq!(info.frame_count, 144);

    // Decode a single 24-frame 672x384 proxy window directly from ffmpeg stdout
    let win = decode_proxy_window(
        &ffmpeg,
        &video,
        24,
        24,
        DEFAULT_PROXY_RING_FRAMES as u32,
        PROXY_WIDTH,
        PROXY_HEIGHT,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode 24-frame 672x384 proxy window");

    assert_eq!(win.start_frame, 24);
    assert_eq!(win.end_frame, 48);
    assert_eq!(win.ring.len(), 24);
    assert!(win.ring.estimated_bytes() <= DEFAULT_PROXY_RING_MAX_BYTES);
    let sample = win.ring.get(30).expect("frame 30 must exist in ring");
    assert_eq!(sample.width, PROXY_WIDTH);
    assert_eq!(sample.height, PROXY_HEIGHT);
    assert_eq!(sample.pixels.len(), (PROXY_WIDTH * PROXY_HEIGHT * 3) as usize);
    drop(win);

    // Verify no temporary PNGs were written into work dir
    let png_count = fs::read_dir(&work)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .count();
    assert_eq!(png_count, 0, "proxy decode must not write temp PNG files");

    // Simulate continuous rolling 24-frame 672x384 playback across all 144 frames
    let report =
        measure_playback_rss_profile(&ffmpeg, &video, 24, info.frame_count).expect("rss profile");
    assert_eq!(report.frames_decoded, 144);
    assert_eq!(report.windows_decoded, 6);
    assert!(report.peak_ring_bytes <= DEFAULT_PROXY_RING_MAX_BYTES);
    assert!(
        report.within_100_mib_budget,
        "core RSS {:.2} MiB exceeded 100 MiB budget",
        report.peak_rss_kib as f64 / 1024.0
    );
    assert!(report.peak_rss_kib <= 100 * 1024);

    println!(
        "[PROXY 672x384 RSS] windows={} frames={} | peak_ring={:.2} MiB | peak_VmRSS={:.2} MiB | VmHWM={:.2} MiB",
        report.windows_decoded,
        report.frames_decoded,
        report.peak_ring_bytes as f64 / (1024.0 * 1024.0),
        report.peak_rss_kib as f64 / 1024.0,
        report.hwm_rss_kib as f64 / 1024.0
    );
}

#[test]
fn anchor_candidate_extractor_returns_up_to_5_before_and_5_after_with_recommendation() {
    let _guard = PROXY_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("anchor_candidates");

    let video = work.join("shot_96f.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &video, 640, 360, 24, 4).expect("generate 96f MP4");

    let (before, after) =
        extract_anchor_candidates(&ffmpeg, &video, 24, 40, 56, 96, 240, 136)
            .expect("extract anchor candidates");
    assert_eq!(before.len(), 5);
    assert_eq!(after.len(), 5);

    assert!(before.iter().all(|c| c.frame_index >= 16 && c.frame_index < 40));
    assert!(after.iter().all(|c| c.frame_index >= 56 && c.frame_index < 80));
    assert!(before.windows(2).all(|w| w[0].frame_index < w[1].frame_index));
    assert!(after.windows(2).all(|w| w[0].frame_index < w[1].frame_index));
    assert!(before.iter().all(|c| c.frame.width == 240 && c.frame.height == 136));
    assert!(after.iter().all(|c| c.frame.width == 240 && c.frame.height == 136));

    assert_eq!(
        before.iter().filter(|c| c.recommended).count(),
        1,
        "exactly one before candidate should be recommended"
    );
    assert_eq!(
        after.iter().filter(|c| c.recommended).count(),
        1,
        "exactly one after candidate should be recommended"
    );

    // Near shot start/end boundaries (<5 frames available on each side)
    let (b_edge, a_edge) =
        extract_anchor_candidates(&ffmpeg, &video, 24, 3, 94, 96, 160, 90)
            .expect("extract edge candidates");
    assert_eq!(b_edge.len(), 3);
    assert_eq!(a_edge.len(), 2);
    assert_eq!(b_edge.iter().filter(|c| c.recommended).count(), 1);
    assert_eq!(a_edge.iter().filter(|c| c.recommended).count(), 1);
}

#[test]
fn span_splice_keep_after_and_regenerate_to_cut_preserve_frame_count_and_span_only_ledger() {
    let _guard = PROXY_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("span_splice_2branch");

    let base_video = work.join("base_96f.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &base_video, 640, 360, 24, 4)
        .expect("generate 4s 96f base MP4");
    let base_info = probe_video_info(&ffmpeg, &base_video).expect("probe base");
    assert_eq!(base_info.frame_count, 96);

    // --- Branch 1: KeepAfter with H3 22f (=17+5) overlap and excess grid frames trimmed ---
    // Repair span [20..66) = 46 frames (22f entry + 2f interior + 22f exit), bridge has 52 frames (6 excess grid frames!).
    let bridge_keep = work.join("bridge_keep_52f.mp4");
    make_bridge_from_base(
        &ffmpeg,
        &base_video,
        &bridge_keep,
        20,
        72,
        24,
        "lutyuv=y=val*0.97+5:u=val:v=val",
    );
    let bridge_keep_info = probe_video_info(&ffmpeg, &bridge_keep).expect("probe bridge_keep");
    assert_eq!(bridge_keep_info.frame_count, 52);

    let keep_out = work.join("candidate_keep_after.mp4");
    let keep_work = work.join("work_keep_after");
    let keep_res = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_video.clone(),
            bridge_video: bridge_keep.clone(),
            work_dir: keep_work,
            out_video: keep_out.clone(),
            fps: 24,
            total_shot_frames: 96,
            before_frame: 20,
            branch: SpliceBranch::KeepAfter { after_frame: 66 },
            overlap_frames: 22,
            allow_failed_seam_for_comparison: false,
        },
    )
    .expect("KeepAfter 22f overlap splice must succeed");

    assert_eq!(
        keep_res.out_frame_count, 96,
        "KeepAfter must preserve exact total_shot_frames (trimming excess grid frames)"
    );
    assert!(keep_res.entry_seam.passed);
    assert_eq!(keep_res.entry_seam.overlap_frames, 22);
    assert!(keep_res.entry_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    let exit_seam = keep_res
        .exit_seam
        .as_ref()
        .expect("KeepAfter must verify exit seam");
    assert!(exit_seam.passed);
    assert_eq!(exit_seam.overlap_frames, 22);
    assert!(exit_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    assert_eq!(keep_res.ledger_png_count, 46);
    assert!(
        keep_res.ledger_png_count < 96,
        "repair ledger must store ONLY repair span PNGs (< total_shot_frames)"
    );

    let keep_probe = probe_video_info(&ffmpeg, &keep_out).expect("probe KeepAfter output");
    assert_eq!(keep_probe.frame_count, 96);
    assert_eq!(keep_probe.width, 640);
    assert_eq!(keep_probe.height, 360);

    // --- Branch 2: RegenerateToCut from frame 72 to end of shot (24f span, 16f overlap) ---
    let bridge_cut = work.join("bridge_cut_24f.mp4");
    make_bridge_from_base(
        &ffmpeg,
        &base_video,
        &bridge_cut,
        72,
        96,
        24,
        "lutyuv=y=val*0.98+4:u=val:v=val",
    );

    let cut_out = work.join("candidate_regen_to_cut.mp4");
    let cut_work = work.join("work_regen_to_cut");
    let cut_res = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_video.clone(),
            bridge_video: bridge_cut,
            work_dir: cut_work,
            out_video: cut_out.clone(),
            fps: 24,
            total_shot_frames: 96,
            before_frame: 72,
            branch: SpliceBranch::RegenerateToCut,
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
    )
    .expect("RegenerateToCut splice must succeed");

    assert_eq!(cut_res.out_frame_count, 96);
    assert!(cut_res.entry_seam.passed);
    assert!(cut_res.exit_seam.is_none());
    assert_eq!(cut_res.ledger_png_count, 24);
    assert!(
        cut_res.ledger_png_count < 96,
        "RegenerateToCut ledger must store ONLY repaired tail PNGs (< total_shot_frames)"
    );

    // --- Branch 3: Failing seam strict rejection vs allow_failed_seam_for_comparison ---
    let bad_bridge = work.join("bridge_bad_negate.mp4");
    make_bridge_from_base(&ffmpeg, &base_video, &bad_bridge, 76, 96, 24, "negate");

    let strict_err = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: base_video.clone(),
            bridge_video: bad_bridge.clone(),
            work_dir: work.join("work_strict_fail"),
            out_video: work.join("strict_fail.mp4"),
            fps: 24,
            total_shot_frames: 96,
            before_frame: 76,
            branch: SpliceBranch::RegenerateToCut,
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
    );
    assert!(matches!(
        strict_err,
        Err(SpliceError::SeamVerificationFailed { .. })
    ));

    let cmp_out = work.join("compare_failed_candidate.mp4");
    let cmp_res = splice_repair_candidate_mp4(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video,
            bridge_video: bad_bridge,
            work_dir: work.join("work_cmp_fail"),
            out_video: cmp_out.clone(),
            fps: 24,
            total_shot_frames: 96,
            before_frame: 76,
            branch: SpliceBranch::RegenerateToCut,
            overlap_frames: 16,
            allow_failed_seam_for_comparison: true,
        },
    )
    .expect("allow_failed_seam_for_comparison must still build MP4 for GUI FAIL-badge compare");

    assert!(!cmp_res.entry_seam.passed);
    assert_eq!(cmp_res.out_frame_count, 96);
    assert!(cmp_out.is_file());
    assert!(cmp_res.rss_kib <= 100 * 1024);

    println!(
        "[SPAN SPLICE] KeepAfter(22f): frames={} ledger_pngs={} entry_psnr={:.2}dB exit_psnr={:.2}dB | RegenToCut(16f): frames={} ledger_pngs={} entry_psnr={:.2}dB | rss={:.2} MiB",
        keep_res.out_frame_count,
        keep_res.ledger_png_count,
        keep_res.entry_seam.min_overlap_psnr_db,
        exit_seam.min_overlap_psnr_db,
        cut_res.out_frame_count,
        cut_res.ledger_png_count,
        cut_res.entry_seam.min_overlap_psnr_db,
        keep_res.rss_kib as f64 / 1024.0
    );
}

fn make_black_then_white_mp4(ffmpeg_bin: &Path, out_video: &Path) {
    let status = Command::new(ffmpeg_bin)
        .args([
            "-y",
            "-v",
            "error",
            "-threads",
            "1",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=24:d=1",
            "-f",
            "lavfi",
            "-i",
            "color=c=white:s=320x180:r=24:d=2",
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-preset",
            "ultrafast",
            "-crf",
            "16",
            "-pix_fmt",
            "yuv420p",
            "-r",
            "24",
            "-fps_mode",
            "cfr",
            "-frames:v",
            "72",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
        ])
        .arg(out_video)
        .status()
        .expect("spawn ffmpeg for black+white concat MP4");
    assert!(status.success(), "ffmpeg black+white concat failed");
}

#[test]
fn proxy_decoder_and_span_splice_respect_in_frame_without_preroll_leak() {
    let _guard = PROXY_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("p0_5_in_frame");

    // 1s black (24f) + 2s white (48f) = 72f total source video
    let video = work.join("black_24f_white_48f.mp4");
    make_black_then_white_mp4(&ffmpeg, &video);

    let info = probe_video_info(&ffmpeg, &video).expect("probe black+white MP4");
    assert_eq!(info.frame_count, 72);

    // Default open (in_frame == 0): frame 0 must be black
    let dec0 = ProxyDecoder::open(&video, 72).expect("open ProxyDecoder at in_frame=0");
    assert_eq!(dec0.in_frame(), 0);
    let f0_black = dec0.decode_window(0, 1).expect("decode frame 0 at in_frame=0");
    assert_eq!(f0_black.len(), 1);
    assert_eq!(f0_black[0].frame_index, 0);
    assert!(
        f0_black[0].pixels[0] <= 30 && f0_black[0].pixels[1] <= 30 && f0_black[0].pixels[2] <= 30,
        "in_frame=0 frame 0 must be black, got {:?}",
        &f0_black[0].pixels[0..3]
    );

    // P0-5: open_with_in_frame(48, 24): take frame 0 must map to source frame 24 (WHITE!)
    let dec = ProxyDecoder::open_with_in_frame(&video, 48, 24)
        .expect("open ProxyDecoder with in_frame=24");
    assert_eq!(dec.in_frame(), 24);
    assert_eq!(dec.total_frames(), 48);

    let frames = dec
        .decode_window(0, 4)
        .expect("decode take window [0..4) with in_frame=24");
    assert_eq!(frames.len(), 4);
    for (i, fr) in frames.iter().enumerate() {
        assert_eq!(
            fr.frame_index, i as u32,
            "ProxyFrame.frame_index must remain take-relative"
        );
        assert_eq!(fr.width, PROXY_WIDTH);
        assert_eq!(fr.height, PROXY_HEIGHT);
        assert!(
            fr.pixels[0] >= 200 && fr.pixels[1] >= 200 && fr.pixels[2] >= 200,
            "take frame {i} with in_frame=24 must be white (>= 200), got {:?}",
            &fr.pixels[0..3]
        );
    }

    // Anchor candidate thumbnails with in_frame=24 must also be pure white with take-relative indices
    let (before, after) =
        extract_anchor_candidates_with_in_frame(&ffmpeg, &video, 24, 24, 12, 24, 48, 160, 90)
            .expect("extract anchor candidates with in_frame=24");
    assert!(!before.is_empty());
    assert!(!after.is_empty());
    for cand in before.iter().chain(after.iter()) {
        assert!(
            cand.frame.pixels[0] >= 200
                && cand.frame.pixels[1] >= 200
                && cand.frame.pixels[2] >= 200,
            "anchor candidate {} with in_frame=24 leaked pre-roll black: {:?}",
            cand.frame_index,
            &cand.frame.pixels[0..3]
        );
    }

    // Span splice with base_in_frame=24 must splice take-relative frames [0..48) without pre-roll black
    let bridge = work.join("white_bridge_30f.mp4");
    make_bridge_from_base(&ffmpeg, &video, &bridge, 34, 64, 24, "");
    let spliced_out = work.join("spliced_in_frame_48f.mp4");
    let res = splice_repair_candidate_mp4_with_options(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: video.clone(),
            bridge_video: bridge,
            work_dir: work.join("work_in_frame_splice"),
            out_video: spliced_out.clone(),
            fps: 24,
            total_shot_frames: 48,
            before_frame: 10,
            branch: SpliceBranch::KeepAfter { after_frame: 40 },
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
        24,
        None,
    )
    .expect("span splice with base_in_frame=24 must succeed");
    assert_eq!(res.out_frame_count, 48);
    assert!(res.entry_seam.passed);
    assert!(res.exit_seam.as_ref().is_some_and(|s| s.passed));

    let out_dec = ProxyDecoder::open(&spliced_out, 48).expect("open spliced output");
    let out_f0 = out_dec.decode_window(0, 1).expect("decode spliced frame 0");
    assert!(
        out_f0[0].pixels[0] >= 200 && out_f0[0].pixels[1] >= 200 && out_f0[0].pixels[2] >= 200,
        "spliced output frame 0 with base_in_frame=24 must be white, got {:?}",
        &out_f0[0].pixels[0..3]
    );
}

#[test]
fn ffmpeg_child_cancellation_kills_process_and_returns_cancelled() {
    let _guard = PROXY_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("external ffmpeg binary must be available");
    let work = e2e_work_dir("p1_8_cancel");

    // 1. Live mid-flight child kill via run_command_cancellable on a 30s realtime-paced ffmpeg
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel);
    let trigger = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let mut cmd = Command::new(&ffmpeg);
    cmd.args([
        "-v",
        "error",
        "-threads",
        "1",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=64x64:r=24:d=30",
        "-f",
        "null",
        "-",
    ]);
    let started = Instant::now();
    let res = run_command_cancellable(&mut cmd, Some(cancel.as_ref()));
    let elapsed = started.elapsed();
    let _ = trigger.join();

    assert!(
        matches!(res, Err(SpliceError::Cancelled)),
        "expected SpliceError::Cancelled, got {res:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "run_command_cancellable must kill child promptly instead of waiting 30s (elapsed={elapsed:?})"
    );

    // 2. ProxyDecoder::decode_window_cancellable honors cancel flag
    let video = work.join("cancel_probe_48f.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &video, 320, 180, 24, 2)
        .expect("generate 2s 48f MP4");
    let dec = ProxyDecoder::open(&video, 48).expect("open ProxyDecoder");
    let pre_cancelled = AtomicBool::new(true);
    let dec_err = dec.decode_window_cancellable(0, 12, Some(&pre_cancelled));
    assert!(matches!(dec_err, Err(SpliceError::Cancelled)));

    let not_cancelled = AtomicBool::new(false);
    let dec_ok = dec
        .decode_window_cancellable(0, 4, Some(&not_cancelled))
        .expect("uncancelled decode_window_cancellable must succeed");
    assert_eq!(dec_ok.len(), 4);

    // 3. splice_repair_candidate_mp4_cancellable aborts cleanly without leaving partial output
    let out_cancelled = work.join("should_not_exist.mp4");
    let splice_err = splice_repair_candidate_mp4_cancellable(
        &ffmpeg,
        &SpanSpliceRequest {
            base_video: video.clone(),
            bridge_video: video,
            work_dir: work.join("work_cancelled_splice"),
            out_video: out_cancelled.clone(),
            fps: 24,
            total_shot_frames: 48,
            before_frame: 10,
            branch: SpliceBranch::RegenerateToCut,
            overlap_frames: 16,
            allow_failed_seam_for_comparison: false,
        },
        Some(&pre_cancelled),
    );
    assert!(matches!(splice_err, Err(SpliceError::Cancelled)));
    assert!(
        !out_cancelled.exists(),
        "cancelled splice must not leave output MP4"
    );
}
