use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use vcue_splice::{
    decode_proxy_window, find_ffmpeg_bin, normalize_2d_clip_for_v2v, probe_video_info,
    render_2d_animatic_mp4, run_generate_synthetic_test_mp4, split_keyframe_frame_counts,
    write_rgb_png, Animatic2DRequest, RgbFrame, DEFAULT_PROXY_RING_MAX_BYTES,
};

static ANIMATIC_SERIAL: Mutex<()> = Mutex::new(());

fn work_dir(case: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("vcue_animatic_2d_e2e_{}", std::process::id()))
        .join(case);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create animatic e2e work dir");
    dir
}

fn write_distinct_synthetic_keyframes(dir: &Path) -> Vec<PathBuf> {
    let specs: [(&str, u32, u32, [u8; 3], u8); 3] = [
        ("kf_01_wide.png", 160, 120, [220, 60, 50], 0),
        ("kf_02_panoramic.png", 200, 100, [50, 200, 80], 1),
        ("kf_03_tall.png", 100, 150, [60, 90, 230], 2),
    ];
    let mut paths = Vec::with_capacity(specs.len());
    for (name, w, h, base_rgb, pattern) in specs {
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 3];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 3;
                let checker = ((x / 16 + y / 16) % 2) == 0;
                let stripe = match pattern {
                    0 => (x % 32) < 6 || (y % 32) < 6,
                    1 => ((x + y) % 28) < 7,
                    _ => {
                        let dx = (x as i32) - (w as i32 / 2);
                        let dy = (y as i32) - (h as i32 / 2);
                        ((dx * dx + dy * dy) / 220) % 2 == 0
                    }
                };
                let boost: i16 = if stripe {
                    35
                } else if checker {
                    -25
                } else {
                    0
                };
                pixels[idx] = (base_rgb[0] as i16 + boost).clamp(0, 255) as u8;
                pixels[idx + 1] = (base_rgb[1] as i16 + boost).clamp(0, 255) as u8;
                pixels[idx + 2] = (base_rgb[2] as i16 + boost).clamp(0, 255) as u8;
            }
        }
        let frame = RgbFrame::new(w, h, pixels).expect("valid synthetic RGB frame");
        let path = dir.join(name);
        write_rgb_png(&path, &frame).expect("write synthetic keyframe PNG");
        paths.push(path);
    }
    paths
}

fn assert_no_temp_mp4_leftovers(dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    for entry in fs::read_dir(dir).expect("read output dir") {
        let name = entry.expect("dir entry").file_name();
        let s = name.to_string_lossy();
        assert!(
            !s.contains(".tmp."),
            "found leftover temporary file in {}: {s}",
            dir.display()
        );
    }
}

fn assert_bt709_yuv420p(ffmpeg_bin: &Path, mp4: &Path) {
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
        .arg(mp4)
        .output()
        .expect("run ffprobe for bt709 check");
    assert!(out.status.success(), "ffprobe failed on {:?}", mp4);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("color_space=bt709"), "missing bt709 space:\n{text}");
    assert!(
        text.contains("color_primaries=bt709"),
        "missing bt709 primaries:\n{text}"
    );
    assert!(
        text.contains("color_transfer=bt709"),
        "missing bt709 transfer:\n{text}"
    );
    assert!(text.contains("pix_fmt=yuv420p"), "missing yuv420p:\n{text}");
}

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    sum as f64 / (a.len().max(1) as f64)
}

#[test]
fn split_keyframe_counts_distributes_remainder_to_last() {
    assert_eq!(split_keyframe_frame_counts(72, 3).unwrap(), vec![24, 24, 24]);
    assert_eq!(split_keyframe_frame_counts(73, 3).unwrap(), vec![24, 24, 25]);
    assert_eq!(split_keyframe_frame_counts(74, 3).unwrap(), vec![24, 24, 26]);
    assert_eq!(split_keyframe_frame_counts(10, 1).unwrap(), vec![10]);
    assert!(split_keyframe_frame_counts(2, 3).is_err());
    assert!(split_keyframe_frame_counts(10, 0).is_err());
}

#[test]
fn render_2d_animatic_static_cut_and_ken_burns_72_frames() {
    let _serial = ANIMATIC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = work_dir("static_and_ken_burns");
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg must be installed");
    let keyframes = write_distinct_synthetic_keyframes(&dir);

    let out_static = dir.join("animatic_static.mp4");
    let res_static = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: keyframes.clone(),
        out_mp4: out_static.clone(),
        width: 160,
        height: 90,
        fps: 24,
        total_frames: 36,
        motion_pan_zoom: false,
    })
    .expect("render static-cut 2D animatic");

    assert_eq!(res_static.out_mp4, out_static);
    assert_eq!(res_static.width, 160);
    assert_eq!(res_static.height, 90);
    assert_eq!(res_static.fps, 24);
    assert_eq!(res_static.frame_count, 36);
    assert_eq!(res_static.keyframe_count, 3);

    let probe_static = probe_video_info(&ffmpeg, &out_static).expect("probe static MP4");
    assert_eq!(probe_static.width, 160);
    assert_eq!(probe_static.height, 90);
    assert_eq!(probe_static.frame_count, 36);
    assert!(
        (probe_static.fps - 24.0).abs() < 0.05,
        "unexpected static fps: {}",
        probe_static.fps
    );
    assert_bt709_yuv420p(&ffmpeg, &out_static);

    let out_kb = dir.join("animatic_ken_burns.mp4");
    let res_kb = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes,
        out_mp4: out_kb.clone(),
        width: 160,
        height: 90,
        fps: 24,
        total_frames: 36,
        motion_pan_zoom: true,
    })
    .expect("render Ken Burns 2D animatic");

    assert_eq!(res_kb.out_mp4, out_kb);
    assert_eq!(res_kb.width, 160);
    assert_eq!(res_kb.height, 90);
    assert_eq!(res_kb.fps, 24);
    assert_eq!(res_kb.frame_count, 36);
    assert_eq!(res_kb.keyframe_count, 3);

    let probe_kb = probe_video_info(&ffmpeg, &out_kb).expect("probe Ken Burns MP4");
    assert_eq!(probe_kb.width, 160);
    assert_eq!(probe_kb.height, 90);
    assert_eq!(probe_kb.frame_count, 36);
    assert!(
        (probe_kb.fps - 24.0).abs() < 0.05,
        "unexpected Ken Burns fps: {}",
        probe_kb.fps
    );
    assert_bt709_yuv420p(&ffmpeg, &out_kb);
    assert_no_temp_mp4_leftovers(&dir);

    // Verify visual content: static-cut holds crisp still within segment and cuts across segments,
    // while Ken Burns exhibits measurable pan/zoom motion inside a segment.
    let static_seg0 = decode_proxy_window(
        &ffmpeg,
        &out_static,
        24,
        0,
        12,
        160,
        90,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode static seg0");
    let static_seg1 = decode_proxy_window(
        &ffmpeg,
        &out_static,
        24,
        12,
        4,
        160,
        90,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode static seg1");
    let s0 = &static_seg0.ring.get(0).expect("s0").pixels;
    let s8 = &static_seg0.ring.get(8).expect("s8").pixels;
    let s12 = &static_seg1.ring.get(12).expect("s12").pixels;
    assert!(
        mean_abs_diff(s0, s8) < 1.5,
        "static hold should stay nearly identical inside segment 0"
    );
    assert!(
        mean_abs_diff(s0, s12) > 25.0,
        "static cut should switch cleanly between keyframe 1 and keyframe 2"
    );

    let kb_seg0 = decode_proxy_window(
        &ffmpeg,
        &out_kb,
        24,
        0,
        12,
        160,
        90,
        DEFAULT_PROXY_RING_MAX_BYTES,
    )
    .expect("decode ken burns seg0");
    let k0 = &kb_seg0.ring.get(0).expect("k0").pixels;
    let k10 = &kb_seg0.ring.get(10).expect("k10").pixels;
    assert!(
        mean_abs_diff(k0, k10) > 2.5,
        "Ken Burns segment should show real pan/zoom motion (diff={})",
        mean_abs_diff(k0, k10)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn render_2d_animatic_handles_remainder_and_single_keyframe() {
    let _serial = ANIMATIC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = work_dir("remainder_and_single");
    let keyframes = write_distinct_synthetic_keyframes(&dir);

    let out_rem = dir.join("animatic_25f.mp4");
    let res_rem = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: keyframes.clone(),
        out_mp4: out_rem.clone(),
        width: 160,
        height: 90,
        fps: 24,
        total_frames: 25,
        motion_pan_zoom: true,
    })
    .expect("render 25-frame animatic with remainder");
    assert_eq!(res_rem.frame_count, 25);
    assert_eq!(res_rem.keyframe_count, 3);

    let out_single = dir.join("animatic_single_kf.mp4");
    let res_single = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: vec![keyframes[0].clone()],
        out_mp4: out_single,
        width: 160,
        height: 90,
        fps: 24,
        total_frames: 12,
        motion_pan_zoom: false,
    })
    .expect("render single-keyframe animatic");
    assert_eq!(res_single.frame_count, 12);
    assert_eq!(res_single.keyframe_count, 1);
    assert_no_temp_mp4_leftovers(&dir);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn normalize_2d_clip_for_v2v_pads_24_to_48_and_trims_longer() {
    let _serial = ANIMATIC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = work_dir("normalize_v2v");
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg must be installed");

    let src_24 = dir.join("src_24f.mp4");
    run_generate_synthetic_test_mp4(&ffmpeg, &src_24, 160, 120, 24, 1)
        .expect("generate 24-frame source clip");
    let src_info = probe_video_info(&ffmpeg, &src_24).expect("probe 24-frame source");
    assert_eq!(src_info.frame_count, 24);

    // Pad 24 frames -> 36 frames and letterbox 4:3 -> 16:9.
    let norm_36 = dir.join("norm_36f.mp4");
    let res_pad = normalize_2d_clip_for_v2v(&src_24, &norm_36, 160, 90, 24, 36)
        .expect("normalize 24f clip to 36f V2V MP4");
    assert_eq!(res_pad.out_mp4, norm_36);
    assert_eq!(res_pad.width, 160);
    assert_eq!(res_pad.height, 90);
    assert_eq!(res_pad.fps, 24);
    assert_eq!(res_pad.frame_count, 36);

    let pad_info = probe_video_info(&ffmpeg, &norm_36).expect("probe normalized 36f MP4");
    assert_eq!(pad_info.width, 160);
    assert_eq!(pad_info.height, 90);
    assert_eq!(pad_info.frame_count, 36);
    assert!((pad_info.fps - 24.0).abs() < 0.05);
    assert_bt709_yuv420p(&ffmpeg, &norm_36);

    // Trim 36 frames -> 18 frames while normalizing fps to 30 and resizing to 128x72.
    let norm_18 = dir.join("norm_18f.mp4");
    let res_trim = normalize_2d_clip_for_v2v(&norm_36, &norm_18, 128, 72, 30, 18)
        .expect("trim 36f clip to 18f V2V MP4");
    assert_eq!(res_trim.width, 128);
    assert_eq!(res_trim.height, 72);
    assert_eq!(res_trim.fps, 30);
    assert_eq!(res_trim.frame_count, 18);
    assert_bt709_yuv420p(&ffmpeg, &norm_18);
    assert_no_temp_mp4_leftovers(&dir);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn error_handling_leaves_no_partial_or_temp_files() {
    let _serial = ANIMATIC_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = work_dir("error_handling");

    // 1. Empty keyframes
    let out_empty = dir.join("empty_kf.mp4");
    let err_empty = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: vec![],
        out_mp4: out_empty.clone(),
        width: 320,
        height: 180,
        fps: 24,
        total_frames: 24,
        motion_pan_zoom: false,
    });
    assert!(err_empty.is_err(), "empty keyframes must error");
    assert!(!out_empty.exists(), "empty keyframes must not create output");

    // 2. Missing keyframe file
    let out_missing = dir.join("missing_kf.mp4");
    let err_missing = render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: vec![dir.join("does_not_exist.png")],
        out_mp4: out_missing.clone(),
        width: 320,
        height: 180,
        fps: 24,
        total_frames: 24,
        motion_pan_zoom: true,
    });
    assert!(err_missing.is_err(), "missing keyframe must error");
    assert!(
        !out_missing.exists(),
        "missing keyframe must not create output"
    );

    // 3. Odd or too-small dimensions
    let valid_kf = write_distinct_synthetic_keyframes(&dir).remove(0);
    let out_odd = dir.join("odd_dim.mp4");
    assert!(render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: vec![valid_kf.clone()],
        out_mp4: out_odd.clone(),
        width: 321,
        height: 180,
        fps: 24,
        total_frames: 24,
        motion_pan_zoom: false,
    })
    .is_err());
    assert!(!out_odd.exists());

    let out_small = dir.join("small_dim.mp4");
    assert!(render_2d_animatic_mp4(&Animatic2DRequest {
        keyframes: vec![valid_kf],
        out_mp4: out_small.clone(),
        width: 32,
        height: 32,
        fps: 24,
        total_frames: 24,
        motion_pan_zoom: false,
    })
    .is_err());
    assert!(!out_small.exists());

    // 4. Corrupt image triggers real ffmpeg failure -> atomic temp file cleaned up, no partial MP4!
    let bad_png = dir.join("corrupt.png");
    fs::write(&bad_png, b"not-a-valid-png-payload").expect("write corrupt png");
    for (name, pan_zoom) in [("corrupt_static.mp4", false), ("corrupt_kb.mp4", true)] {
        let out_corrupt = dir.join(name);
        let err_corrupt = render_2d_animatic_mp4(&Animatic2DRequest {
            keyframes: vec![bad_png.clone()],
            out_mp4: out_corrupt.clone(),
            width: 320,
            height: 180,
            fps: 24,
            total_frames: 24,
            motion_pan_zoom: pan_zoom,
        });
        assert!(err_corrupt.is_err(), "corrupt keyframe must error ({name})");
        assert!(
            !out_corrupt.exists(),
            "failed ffmpeg render must not leave output MP4 ({name})"
        );
    }

    // 5. Missing/corrupt source in normalize_2d_clip_for_v2v
    let out_norm_missing = dir.join("norm_missing.mp4");
    assert!(normalize_2d_clip_for_v2v(
        &dir.join("missing_src.mp4"),
        &out_norm_missing,
        320,
        180,
        24,
        48
    )
    .is_err());
    assert!(!out_norm_missing.exists());

    let bad_mp4 = dir.join("corrupt.mp4");
    fs::write(&bad_mp4, b"not-an-mp4").expect("write corrupt mp4");
    let out_norm_bad = dir.join("norm_bad.mp4");
    assert!(normalize_2d_clip_for_v2v(&bad_mp4, &out_norm_bad, 320, 180, 24, 48).is_err());
    assert!(!out_norm_bad.exists());

    assert_no_temp_mp4_leftovers(&dir);
    let _ = fs::remove_dir_all(&dir);
}
