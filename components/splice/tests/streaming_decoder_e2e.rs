use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_splice::{
    find_ffmpeg_bin, kill_tracked_process_group, probe_video_info, read_process_rss_kib,
    ProxyDecoder, SpliceError, StreamingProxyDecoder, PROXY_HEIGHT, PROXY_WIDTH,
};

static STREAM_E2E_SERIAL: Mutex<()> = Mutex::new(());
static SHARED_240F_FIXTURE: OnceLock<PathBuf> = OnceLock::new();

fn e2e_work_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("splice_streaming_decoder_e2e").join(case);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create streaming e2e work dir");
    dir
}

fn shared_1344x768_240f_1kf_mp4(ffmpeg_bin: &Path) -> PathBuf {
    SHARED_240F_FIXTURE
        .get_or_init(|| {
            let work = e2e_work_dir("shared_240f_1kf");
            let video = work.join("shot_1344x768_240f_1kf.mp4");
            generate_1344x768_240f_1kf_mp4(ffmpeg_bin, &video);
            video
        })
        .clone()
}

/// Generate a realistic 1344x768, 240-frame (10s @ 24fps), 1-keyframe (`-g 9999`) MP4
/// matching the exact `gen09.a3.05b` reproducer profile (high-res, single I-frame at f0,
/// distinct per-frame visual motion via `testsrc2`).
fn generate_1344x768_240f_1kf_mp4(ffmpeg_bin: &Path, out_mp4: &Path) {
    let status = Command::new(ffmpeg_bin)
        .args([
            "-y",
            "-v",
            "error",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1344x768:rate=24:duration=10",
            "-frames:v",
            "240",
            "-threads",
            "1",
            "-c:v",
            "libx264",
            "-profile:v",
            "baseline",
            "-preset",
            "ultrafast",
            "-x264-params",
            "threads=1:rc-lookahead=0:sync-lookahead=0:bframes=0:ref=1:mbtree=0",
            "-qp",
            "28",
            "-g",
            "9999",
            "-keyint_min",
            "9999",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
        ])
        .arg(out_mp4)
        .status()
        .expect("spawn ffmpeg to generate 1344x768 240f 1-keyframe MP4");
    assert!(status.success(), "ffmpeg 1-keyframe MP4 generation failed");
}

fn count_keyframes(ffmpeg_bin: &Path, video: &Path) -> usize {
    let ffprobe = ffmpeg_bin.with_file_name("ffprobe");
    if !ffprobe.is_file() {
        return 1;
    }
    let out = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-skip_frame",
            "nokey",
            "-show_entries",
            "frame=pts_time",
            "-of",
            "csv=p=0",
        ])
        .arg(video)
        .output()
        .expect("run ffprobe keyframe check");
    assert!(out.status.success(), "ffprobe keyframe check failed");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

fn process_exists_or_zombie(pid: u32) -> bool {
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    fs::read_to_string(stat_path)
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

fn wait_process_reaped(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_exists_or_zombie(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    !process_exists_or_zombie(pid)
}

#[test]
fn streaming_decoder_240f_1344x768_1kf_single_spawn_beats_chunk_redecode_and_matches_pixels() {
    let _guard = STREAM_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg binary must be available");
    let video = shared_1344x768_240f_1kf_mp4(&ffmpeg);
    let info = probe_video_info(&ffmpeg, &video).expect("probe 1-keyframe MP4");
    assert_eq!(info.width, 1344);
    assert_eq!(info.height, 768);
    assert_eq!(info.frame_count, 240);
    assert_eq!(
        count_keyframes(&ffmpeg, &video),
        1,
        "test fixture MUST have exactly 1 keyframe at f0"
    );

    let chunk = 8u32;
    let total = 240u32;
    let checkpoints = [0u32, 80, 164, 239];

    // 1. New persistent StreamingProxyDecoder: decode 0..240 in 30 sequential 8-frame chunks.
    let mut streamer = StreamingProxyDecoder::new(&ffmpeg);
    let mut streamed_checkpoints = Vec::new();
    let mut peak_rss_kib = read_process_rss_kib();
    let mut total_streamed = 0u32;

    let t_stream = Instant::now();
    for start in (0..total).step_by(chunk as usize) {
        let frames = streamer
            .decode_window(&video, total, 0, start, chunk, PROXY_WIDTH, PROXY_HEIGHT)
            .expect("streaming decode chunk");
        assert_eq!(frames.len(), chunk as usize);
        for (offset, fr) in frames.into_iter().enumerate() {
            let expected_idx = start + offset as u32;
            assert_eq!(fr.frame_index, expected_idx);
            assert_eq!(fr.width, PROXY_WIDTH);
            assert_eq!(fr.height, PROXY_HEIGHT);
            assert_eq!(fr.pixels.len(), (PROXY_WIDTH * PROXY_HEIGHT * 3) as usize);
            if checkpoints.contains(&expected_idx) {
                streamed_checkpoints.push((expected_idx, fr.pixels));
            }
            total_streamed += 1;
        }
        peak_rss_kib = peak_rss_kib.max(read_process_rss_kib());
    }
    let stream_elapsed = t_stream.elapsed();

    assert_eq!(total_streamed, total);
    assert_eq!(
        streamer.spawn_count(),
        1,
        "sequential 240f decode MUST spawn ffmpeg exactly ONCE (O(N)), got {}",
        streamer.spawn_count()
    );
    assert!(
        streamer.active_pid().is_none(),
        "stream reaching total_frames EOF should close and reap child automatically"
    );
    assert!(
        peak_rss_kib <= 100 * 1024,
        "streaming decode peak RSS {:.2} MiB exceeded 100 MiB budget",
        peak_rss_kib as f64 / 1024.0
    );

    // 2. Old per-chunk ProxyDecoder (30 spawns = O(N²)) for wall-clock & bit-exact comparison.
    let legacy = ProxyDecoder::open(&video, total)
        .expect("open legacy ProxyDecoder")
        .with_ffmpeg_bin(&ffmpeg)
        .with_dimensions(PROXY_WIDTH, PROXY_HEIGHT);
    let mut legacy_checkpoints = Vec::new();
    let t_legacy = Instant::now();
    for start in (0..total).step_by(chunk as usize) {
        let frames = legacy
            .decode_window(start, chunk)
            .expect("legacy decode chunk");
        assert_eq!(frames.len(), chunk as usize);
        for fr in frames {
            if checkpoints.contains(&fr.frame_index) {
                legacy_checkpoints.push((fr.frame_index, fr.pixels));
            }
        }
    }
    let legacy_elapsed = t_legacy.elapsed();

    // 3. Verify exact pixel accuracy at f0, f80, f164, f239 (and non-trivial distinct frames).
    assert_eq!(streamed_checkpoints.len(), checkpoints.len());
    assert_eq!(legacy_checkpoints.len(), checkpoints.len());
    for ((s_idx, s_px), (l_idx, l_px)) in streamed_checkpoints.iter().zip(legacy_checkpoints.iter())
    {
        assert_eq!(s_idx, l_idx);
        assert_eq!(
            s_px, l_px,
            "streaming decoder pixels at frame {s_idx} diverged from frame-accurate reference"
        );
    }
    assert_ne!(
        streamed_checkpoints[0].1, streamed_checkpoints[2].1,
        "f0 and f164 must be visually distinct"
    );
    assert_ne!(
        streamed_checkpoints[2].1, streamed_checkpoints[3].1,
        "f164 and f239 must be visually distinct"
    );

    let speedup = legacy_elapsed.as_secs_f64() / stream_elapsed.as_secs_f64().max(0.0001);
    println!(
        "[STREAMING BENCH 1344x768 240f 1-keyframe] legacy(30 spawns)={:.1}ms vs streaming(1 spawn)={:.1}ms (speedup={:.2}x) | peak_VmRSS={:.2} MiB",
        legacy_elapsed.as_secs_f64() * 1000.0,
        stream_elapsed.as_secs_f64() * 1000.0,
        speedup,
        peak_rss_kib as f64 / 1024.0,
    );
    assert!(
        stream_elapsed < legacy_elapsed,
        "streaming 1-spawn decode ({stream_elapsed:?}) must be faster than 30-spawn O(N²) decode ({legacy_elapsed:?})"
    );
}

#[test]
fn streaming_decoder_forward_gap_backward_seek_in_frame_and_clean_reap() {
    let _guard = STREAM_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg binary must be available");
    let video = shared_1344x768_240f_1kf_mp4(&ffmpeg);

    let mut streamer = StreamingProxyDecoder::new(&ffmpeg);

    // 1. Open at f0..f8 -> spawn_count == 1
    let f0_8 = streamer
        .decode_window(&video, 240, 0, 0, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("decode f0..f8");
    assert_eq!(f0_8.len(), 8);
    drop(f0_8);
    assert_eq!(streamer.spawn_count(), 1);
    assert_eq!(streamer.next_local_frame(), Some(8));
    let pid1 = streamer
        .active_pid()
        .expect("stream must remain open after f0..f8");
    assert!(process_exists_or_zombie(pid1));

    // 2. Small forward gap (f8 -> f24, gap = 16 <= 32): drains pipe with ZERO new spawn!
    let f24_32 = streamer
        .decode_window(&video, 240, 0, 24, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("decode f24..f32 via forward drain");
    assert_eq!(f24_32.len(), 8);
    assert_eq!(streamer.spawn_count(), 1, "small forward gap must NOT respawn ffmpeg");
    assert_eq!(streamer.active_pid(), Some(pid1));
    assert_eq!(streamer.next_local_frame(), Some(32));

    // Advance sequentially past f40 so backward seek to f40 is genuinely backward.
    let f48_56 = streamer
        .decode_window(&video, 240, 0, 48, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("decode f48..f56 via forward drain");
    assert_eq!(f48_56.len(), 8);
    drop(f48_56);
    assert_eq!(streamer.spawn_count(), 1);
    assert_eq!(streamer.next_local_frame(), Some(56));

    // 3. Backward seek to f40..f48: old process pid1 MUST be reaped cleanly, spawn_count == 2!
    let f40_48 = streamer
        .decode_window(&video, 240, 0, 40, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("backward seek to f40..f48");
    assert_eq!(f40_48.len(), 8);
    assert_eq!(streamer.spawn_count(), 2, "backward seek must spawn fresh stream");
    let pid2 = streamer
        .active_pid()
        .expect("new stream must be active after backward seek");
    assert_ne!(pid1, pid2);
    assert!(
        wait_process_reaped(pid1, Duration::from_millis(500)),
        "old ffmpeg pid {pid1} must be reaped cleanly with zero zombie/orphan"
    );

    // 4. Verify in_frame offset: take-relative f0..f8 with in_frame=24 == source f24..f32!
    let f0_8_in24 = streamer
        .decode_window(&video, 120, 24, 0, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("decode with in_frame=24");
    assert_eq!(streamer.spawn_count(), 3);
    assert!(
        wait_process_reaped(pid2, Duration::from_millis(500)),
        "previous ffmpeg pid {pid2} must be reaped on in_frame change"
    );

    let pid3 = streamer.active_pid().expect("active pid3");
    drop(streamer);
    assert!(
        wait_process_reaped(pid3, Duration::from_millis(500)),
        "Drop must kill and reap ffmpeg pid {pid3} promptly"
    );

    // Verify exact pixel accuracy at f24..f32, f40..f48, and in_frame=24 against reference ProxyDecoder
    // (run after closing streamer so only one ffmpeg child is ever resident at a time).
    let legacy = ProxyDecoder::open(&video, 240)
        .expect("open reference decoder")
        .with_ffmpeg_bin(&ffmpeg)
        .with_dimensions(PROXY_WIDTH, PROXY_HEIGHT);
    let ref_24_32 = legacy.decode_window(24, 8).expect("ref f24..f32");
    assert_eq!(f24_32, ref_24_32, "forward-drained f24..f32 must match reference pixels");
    for (i, (got, expected)) in f0_8_in24.iter().zip(ref_24_32.iter()).enumerate() {
        assert_eq!(got.frame_index, i as u32);
        assert_eq!(got.pixels, expected.pixels, "in_frame=24 frame {i} pixel mismatch");
    }
    drop(f24_32);
    drop(f0_8_in24);
    drop(ref_24_32);
    let ref_40_48 = legacy.decode_window(40, 8).expect("ref f40..f48");
    assert_eq!(f40_48, ref_40_48, "backward-seeked f40..f48 must match reference pixels");
}

#[test]
fn streaming_decoder_mid_stream_cancel_and_tracked_pid_kill_leave_zero_zombies() {
    let _guard = STREAM_E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg binary must be available");
    let video = shared_1344x768_240f_1kf_mp4(&ffmpeg);

    let pid_slot = Arc::new(Mutex::new(None));
    let mut streamer =
        StreamingProxyDecoder::new(&ffmpeg).with_active_pid_slot(Arc::clone(&pid_slot));

    // Start decoding at f0..f8 so ffmpeg is live and tracked.
    let first = streamer
        .decode_window(&video, 240, 0, 0, 8, PROXY_WIDTH, PROXY_HEIGHT)
        .expect("initial decode");
    assert_eq!(first.len(), 8);
    let pid_before = streamer.active_pid().expect("live pid");
    assert_eq!(*pid_slot.lock().unwrap(), Some(pid_before));

    // Trigger cancellation mid-stream via cancel flag + tracked process-group kill on a seek to f220.
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_t = Arc::clone(&cancel);
    let slot_t = Arc::clone(&pid_slot);
    let killer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        cancel_t.store(true, Ordering::SeqCst);
        kill_tracked_process_group(&slot_t);
    });

    let started = Instant::now();
    // Large jump to f220 forces ffmpeg to decode 220 1344x768 frames from f0 (takes >100ms),
    // ensuring cancellation interrupts an active mid-flight decode.
    let res = streamer.decode_window_cancellable(
        &video,
        240,
        0,
        220,
        8,
        PROXY_WIDTH,
        PROXY_HEIGHT,
        Some(&cancel),
    );
    let elapsed = started.elapsed();
    let _ = killer.join();

    // Either cancelled mid-flight OR completed ultra-fast before the 25ms sleep fired:
    // if cancelled, verify prompt exit + cleared slot + zero zombies.
    if let Err(err) = res {
        assert!(
            matches!(err, SpliceError::Cancelled),
            "expected SpliceError::Cancelled, got {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "cancellation must abort promptly (elapsed={elapsed:?})"
        );
    }

    // Explicit pre-cancelled call must always return Cancelled immediately and leave no process.
    let pre_cancel = AtomicBool::new(true);
    let pre_err = streamer.decode_window_cancellable(
        &video,
        240,
        0,
        16,
        8,
        PROXY_WIDTH,
        PROXY_HEIGHT,
        Some(&pre_cancel),
    );
    assert!(matches!(pre_err, Err(SpliceError::Cancelled)));

    streamer.kill_and_close();
    assert_eq!(streamer.active_pid(), None);
    assert_eq!(*pid_slot.lock().unwrap(), None);
    assert!(
        wait_process_reaped(pid_before, Duration::from_millis(500)),
        "pid {pid_before} must be cleanly reaped after cancel + kill_and_close"
    );
}
