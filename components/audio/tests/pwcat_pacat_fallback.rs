//! R60 (v0.0.46) regression tests for `pw-cat` -> `pacat` startup connection fallback.
//!
//! Covers all six acceptance criteria without touching real speakers:
//! 1. Deterministic ordering where the first PCM write(s) succeed into the kernel pipe buffer
//!    BEFORE `pw-cat` exits with a connection error: `pacat` launches once and receives 100% of
//!    the PCM stream from the playback start position (including buffered chunks never played by
//!    `pw-cat`), for both normal-length (> 64 KiB) and short (<= 64 KiB) clips.
//! 2. After fallback, A/V master clock tracks `pacat` accurately and seek, loop, mute, and stop
//!    work identically to normal playback.
//! 3. When both `pw-cat` and `pacat` fail, playback stops with an error, does not retry, and
//!    leaves no orphan child processes behind.
//! 4. Mid-playback `pw-cat` drop (> pipe capacity consumed), hung/unresponsive `pw-cat`, and
//!    normal `pw-cat` playback do not trigger `pacat` fallback.
//! 5. `play_from_frame()` returns immediately without waiting on the caller/window thread.

#[cfg(unix)]
mod unix_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};
    use vcue_audio::{
        AudioSinkBackend, ChapterAudioPlayer, PLAYBACK_SAMPLE_RATE, STREAM_CHUNK_FRAMES,
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "vcue_r60_pwcat_fb_{tag}_{}_{}",
            std::process::id(),
            n
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("mkdir temp dir");
        d
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).expect("write script");
        let mut perms = fs::metadata(path).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    fn write_release_pwcat(bin: &Path, pw_log: &Path, release_file: &Path) {
        write_exec(
            &bin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\necho 'error: pw_context_connect() failed: Host is down' >&2\nexit 1\n",
                pw_log.display(),
                release_file.display(),
            ),
        );
    }

    struct PathGuard {
        old_path: Option<String>,
        old_audio: Option<String>,
    }

    impl PathGuard {
        fn prepend(fakebin: &Path) -> Self {
            let old_path = std::env::var("PATH").ok();
            let old_audio = std::env::var("VCUE_AUDIO").ok();
            let new_path = match &old_path {
                Some(p) => format!("{}:{p}", fakebin.display()),
                None => fakebin.display().to_string(),
            };
            std::env::set_var("PATH", new_path);
            std::env::set_var("VCUE_AUDIO", "pw-cat");
            Self {
                old_path,
                old_audio,
            }
        }
    }

    impl Drop for PathGuard {
        fn drop(&mut self) {
            match &self.old_path {
                Some(v) => std::env::set_var("PATH", v),
                None => std::env::remove_var("PATH"),
            }
            match &self.old_audio {
                Some(v) => std::env::set_var("VCUE_AUDIO", v),
                None => std::env::remove_var("VCUE_AUDIO"),
            }
        }
    }

    /// Generate a distinctive, non-zero stereo 48 kHz PCM16LE sequence where every stereo frame
    /// index `f` encodes a unique `(L, R)` pair so any dropped or shifted chunk is caught
    /// byte-for-byte.
    fn make_tagged_stereo_pcm(num_frames: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(num_frames * 2);
        for f in 0..num_frames {
            let l = (((f * 7 + 13) % 30_000) as i16) + 1000;
            let r = -((((f * 11 + 29) % 30_000) as i16) + 1000);
            out.push(l);
            out.push(r);
        }
        out
    }

    fn pcm_to_le_bytes(samples: &[i16]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for &s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        bytes
    }

    fn read_logged_pids(log_path: &Path) -> Vec<u32> {
        let Ok(text) = fs::read_to_string(log_path) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect()
    }

    fn is_pid_alive(pid: u32) -> bool {
        let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
        let Ok(stat) = fs::read_to_string(stat_path) else {
            return false;
        };
        // Treat zombies ('Z') as dead only if already reaped; a lingering zombie still has a
        // `/proc/<pid>/stat` entry so returning true here catches unreaped zombies too.
        !stat.is_empty()
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        pred()
    }

    /// RAII guard that always writes the fake `pw-cat` release marker on drop (before `player`
    /// drops) so an assertion failure can never hang inside `ChapterAudioPlayer::stop_worker`.
    struct ReleaseOnDrop(PathBuf);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"drop-release");
        }
    }

    /// Query the kernel's current default pipe capacity so tests can handle both standard 64 KiB
    /// pipes and 4/8 KiB pipes shrunk transiently under `pipe-user-pages-soft`.
    fn current_kernel_pipe_capacity() -> usize {
        #[cfg(target_os = "linux")]
        {
            const F_GETPIPE_SZ: i32 = 1032;
            extern "C" {
                fn pipe(fds: *mut i32) -> i32;
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
                fn close(fd: i32) -> i32;
            }
            let mut fds = [-1i32; 2];
            if unsafe { pipe(fds.as_mut_ptr()) } == 0 {
                let sz = unsafe { fcntl(fds[1], F_GETPIPE_SZ) };
                unsafe {
                    close(fds[0]);
                    close(fds[1]);
                }
                if sz > 0 {
                    return sz as usize;
                }
            }
        }
        65_536
    }

    /// Wait until the feeder has provably written into `pw-cat`'s pipe buffer while `pw-cat` is
    /// still alive. When the kernel pipe fits a full chunk (`>= chunk_bytes`), asserts
    /// `samples_emitted() >= min_frames` (full `write_all` succeeded); if the host hit
    /// `pipe-user-pages-soft` and shrank pipes below `chunk_bytes`, waits for `pw-cat` spawn and
    /// partial pipe fill before releasing.
    fn wait_for_buffered_write(
        player: &ChapterAudioPlayer,
        pw_log: &Path,
        min_frames: u64,
        chunk_bytes: usize,
    ) {
        // On Linux `ChildProcessGuard` shrinks its audio stdin pipe to 8 KiB for tight A/V sync.
        let effective_pipe_cap = if cfg!(target_os = "linux") {
            current_kernel_pipe_capacity().min(8_192)
        } else {
            current_kernel_pipe_capacity()
        };
        if effective_pipe_cap >= chunk_bytes {
            assert!(
                wait_until(Duration::from_secs(2), || {
                    player.samples_emitted() >= min_frames
                }),
                "feeder must have written >= {min_frames} frames into pw-cat pipe buffer before pw-cat exits (pipe_cap={effective_pipe_cap}, emitted={})",
                player.samples_emitted()
            );
        } else {
            assert!(
                wait_until(Duration::from_secs(2), || !read_logged_pids(pw_log).is_empty()),
                "pw-cat must have spawned"
            );
            thread::sleep(Duration::from_millis(60));
        }
    }

    #[test]
    fn pwcat_startup_fail_after_first_write_falls_back_to_pacat_without_losing_buffered_pcm() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("startup_replay");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        // --- Subcase 1: Normal length (> 64 KiB) starting from a non-zero frame (frame 10) ---
        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");
        let release_file = dir.join("release_pwcat");
        let out_pcm = dir.join("pacat_out.pcm");

        write_release_pwcat(&fakebin, &pw_log, &release_file);
        write_exec(
            &fakebin.join("pacat"),
            &format!("#!/bin/sh\necho \"$$\" >> '{}'\ncat > '{}'\n", pa_log.display(), out_pcm.display()),
        );

        let _env = PathGuard::prepend(&fakebin);

        // 1.25s stereo 48 kHz = 60,000 frames (240,000 bytes > 64 KiB pipe buffer); 30 video frames @ 24fps.
        let total_frames = (PLAYBACK_SAMPLE_RATE as usize) * 5 / 4;
        let samples = make_tagged_stereo_pcm(total_frames);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load pcm");

        let start_frame = 10u32; // 10/24s = 20,000 stereo frames -> 40,000 frames remaining = 160,000 bytes
        let start_sample = 20_000usize;
        let _release_guard = ReleaseOnDrop(release_file.clone());
        player.play_from_frame(start_frame).expect("play from 10");

        // GUARANTEE exact bug ordering: first write(s) enter pw-cat's pipe buffer BEFORE pw-cat exits.
        wait_for_buffered_write(
            &player,
            &pw_log,
            STREAM_CHUNK_FRAMES as u64,
            STREAM_CHUNK_FRAMES * 4,
        );
        assert_eq!(read_logged_pids(&pw_log).len(), 1, "pw-cat spawned once");
        assert_eq!(
            read_logged_pids(&pa_log).len(),
            0,
            "pacat must not launch before pw-cat fails"
        );

        // Now allow pw-cat to exit with connection failure.
        fs::write(&release_file, b"go").expect("write release");

        // Wait for fallback playback to finish naturally.
        assert!(
            wait_until(Duration::from_secs(3), || !player.state().is_playing),
            "playback should complete via pacat fallback; state={:?}",
            player.state()
        );

        let st = player.state();
        assert_eq!(st.backend, AudioSinkBackend::Pacat);
        assert!(
            st.last_error.is_none(),
            "fallback playback must not report error; got {:?}",
            st.last_error
        );

        let pw_pids = read_logged_pids(&pw_log);
        let pa_pids = read_logged_pids(&pa_log);
        assert_eq!(pw_pids.len(), 1, "pw-cat must run once");
        assert_eq!(pa_pids.len(), 1, "pacat must run exactly once");

        let captured = fs::read(&out_pcm).expect("read pacat captured pcm");
        let expected = pcm_to_le_bytes(&samples[start_sample * 2..]);
        assert_eq!(captured.len(), expected.len(), "pacat must receive every byte from start_frame");
        assert_eq!(captured, expected, "pacat PCM bytes must match byte-for-byte from start_frame");
        assert!(wait_until(Duration::from_secs(1), || !is_pid_alive(pw_pids[0]) && !is_pid_alive(pa_pids[0])));

        // --- Subcase 2: Guaranteed full write_all completion BEFORE pw-cat exits, even on a
        // 1-page (4 KiB) pipe under pipe-user-pages-soft: 800 frames = 3,200 bytes <= 4,096 B ---
        let _ = fs::remove_file(&pw_log);
        let _ = fs::remove_file(&pa_log);
        let _ = fs::remove_file(&release_file);
        let _ = fs::remove_file(&out_pcm);

        let short_frames = 800usize; // 3,200 bytes <= 4 KiB (1 page), always completes write_all
        let short_samples = make_tagged_stereo_pcm(short_frames);
        player
            .load_pcm_stereo_48k(&short_samples)
            .expect("load short pcm");
        player.play_from_frame(0).expect("play short");

        assert!(
            wait_until(Duration::from_secs(2), || {
                player.samples_emitted() >= short_frames as u64
            }),
            "first write_all (3200 B) MUST succeed into pw-cat pipe before pw-cat exits; emitted={}",
            player.samples_emitted()
        );
        assert_eq!(read_logged_pids(&pa_log).len(), 0);
        fs::write(&release_file, b"go").expect("release short pw-cat");

        assert!(
            wait_until(Duration::from_secs(3), || !player.state().is_playing),
            "short clip fallback must finish cleanly"
        );
        assert_eq!(player.state().backend, AudioSinkBackend::Pacat);
        assert!(player.state().last_error.is_none());
        assert_eq!(read_logged_pids(&pw_log).len(), 1);
        assert_eq!(read_logged_pids(&pa_log).len(), 1);
        let short_captured = fs::read(&out_pcm).expect("read short pacat pcm");
        let short_expected = pcm_to_le_bytes(&short_samples);
        assert_eq!(
            short_captured, short_expected,
            "short clip fallback must deliver 100% of PCM bytes to pacat"
        );

        // --- Subcase 3: Looping 800-frame (3,200 B) chunk forces write_all Ok(()) >= 1 AND
        // subsequent EPIPE on write_all (not EOF) regardless of kernel pipe capacity (4..64 KiB) ---
        let _ = fs::remove_file(&pw_log);
        let _ = fs::remove_file(&pa_log);
        let _ = fs::remove_file(&release_file);
        let _ = fs::remove_file(&out_pcm);

        let mut loop_player = ChapterAudioPlayer::with_backend(60, AudioSinkBackend::PwCat);
        let _loop_release_guard = ReleaseOnDrop(release_file.clone());
        let loop_pcm = make_tagged_stereo_pcm(4_800); // 6 frames @ 60fps = 800 stereo frames/video frame
        loop_player
            .load_pcm_stereo_48k(&loop_pcm)
            .expect("load 60fps pcm");
        loop_player.play_loop_frames(2, 3).expect("play 3200B loop");

        // Chunk is 800 stereo frames (3,200 B <= 4 KiB page): write_all MUST return Ok(()) at least
        // once BEFORE pw-cat exits, proving `chunks_written >= 1` -> EPIPE -> pacat fallback!
        assert!(
            wait_until(Duration::from_secs(2), || loop_player.samples_emitted() >= 800),
            "3200 B loop chunk must complete write_all before pw-cat exits; emitted={}",
            loop_player.samples_emitted()
        );
        assert_eq!(read_logged_pids(&pa_log).len(), 0);
        fs::write(&release_file, b"go").expect("release loop pw-cat");

        assert!(
            wait_until(Duration::from_secs(3), || {
                loop_player.state().backend == AudioSinkBackend::Pacat
                    && loop_player.loop_revolutions() >= 1
            }),
            "write_all EPIPE after succeeded first write must fall back to pacat; state={:?}",
            loop_player.state()
        );
        loop_player.stop();
        assert_eq!(read_logged_pids(&pw_log).len(), 1);
        assert_eq!(read_logged_pids(&pa_log).len(), 1);
        let loop_captured = fs::read(&out_pcm).expect("read loop pacat pcm");
        let expected_loop_chunk = pcm_to_le_bytes(&loop_pcm[1_600 * 2..2_400 * 2]);
        assert!(
            loop_captured.starts_with(&expected_loop_chunk),
            "pacat loop stream must start at exact loop start frame 2 (sample 1600)"
        );

        drop(loop_player);
        drop(_release_guard);
        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pacat_fallback_preserves_av_clock_seek_loop_mute_and_stop() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("controls_after_fb");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");
        let release_file = dir.join("release_pwcat");
        let out_pcm = dir.join("pacat_paced.pcm");

        write_release_pwcat(&fakebin, &pw_log, &release_file);
        // Real-time paced fake pacat (~16 KiB per 80ms) that records everything it receives.
        write_exec(
            &fakebin.join("pacat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  chunk=$(dd bs=16384 count=1 iflag=fullblock 2>/dev/null | tee -a '{}' | wc -c)\n  [ \"$chunk\" -eq 0 ] && break\n  sleep 0.08\ndone\n",
                pa_log.display(),
                out_pcm.display(),
            ),
        );

        let _env = PathGuard::prepend(&fakebin);

        // 3.0s stereo 48 kHz = 72 video frames @ 24fps (every sample strictly non-zero!)
        let total_frames = (PLAYBACK_SAMPLE_RATE as usize) * 3;
        let samples = make_tagged_stereo_pcm(total_frames);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load 3s pcm");

        // --- Part A: Linear playback -> fallback -> A/V clock -> seek -> mute -> stop ---
        let _release_guard = ReleaseOnDrop(release_file.clone());
        player.play_from_frame(0).expect("play from 0");
        wait_for_buffered_write(
            &player,
            &pw_log,
            STREAM_CHUNK_FRAMES as u64,
            STREAM_CHUNK_FRAMES * 4,
        );
        fs::write(&release_file, b"go").expect("release pw-cat");

        assert!(
            wait_until(Duration::from_secs(2), || {
                player.state().backend == AudioSinkBackend::Pacat
                    && player.samples_emitted() >= STREAM_CHUNK_FRAMES as u64
            }),
            "must fall back to pacat and start streaming; state={:?}",
            player.state()
        );
        assert!(player.state().is_playing);
        assert!(player.state().last_error.is_none());

        // Let paced pacat advance and check A/V clock advances monotonically.
        thread::sleep(Duration::from_millis(260));
        let clk_a = player
            .audio_clock_ms()
            .expect("audio_clock_ms during pacat playback");
        let frame_a = player
            .audio_clock_frame()
            .expect("audio_clock_frame during pacat playback");
        assert!(
            clk_a > 50.0 && frame_a >= 1 && frame_a < 36,
            "expected reasonable early A/V clock on pacat; ms={clk_a}, frame={frame_a}"
        );

        // Seek to frame 40 (~1666 ms) during pacat playback.
        player.seek_frame(40);
        let frame_after_seek = player
            .audio_clock_frame()
            .expect("audio_clock_frame after seek");
        assert!(
            frame_after_seek >= 40,
            "seek_frame(40) must re-anchor A/V clock >= 40, got {frame_after_seek}"
        );
        // Let paced pacat drain past the 64 KiB pipe buffer so seeked PCM is flushed to disk.
        let emitted_at_seek = player.samples_emitted();
        assert!(
            wait_until(Duration::from_secs(2), || {
                player.samples_emitted() >= emitted_at_seek + (STREAM_CHUNK_FRAMES as u64) * 5
            }),
            "paced pacat must drain seeked chunks"
        );

        // Mute during pacat playback: must stream all-zero PCM chunks while keeping playback alive.
        player.set_muted(true);
        assert!(player.state().muted);
        assert!(player.state().is_playing);
        let emitted_at_mute = player.samples_emitted();
        // Wait for > 6 chunks (6 * 16 KiB > 64 KiB pipe buffer) so >= 1 muted chunk is guaranteed
        // to be read out of the pipe by paced pacat before stopping.
        assert!(
            wait_until(Duration::from_secs(2), || {
                player.samples_emitted() >= emitted_at_mute + (STREAM_CHUNK_FRAMES as u64) * 6
            }),
            "paced pacat must drain >= 1 muted zero chunk past the 64 KiB pipe buffer"
        );
        assert!(player.state().is_playing);
        player.set_muted(false);
        assert!(!player.state().muted);

        // Stop must end playback cleanly and reap pacat.
        player.stop();
        assert!(!player.state().is_playing);
        assert_eq!(player.state().current_frame, 0);
        let pa_pids_a = read_logged_pids(&pa_log);
        assert_eq!(pa_pids_a.len(), 1);
        assert!(wait_until(Duration::from_secs(1), || !is_pid_alive(
            pa_pids_a[0]
        )));

        // Verify the captured stream starts with exact frame-0 PCM (no lost prefix!), contains
        // seeked audio from frame 40 (sample 80_000), AND contains a 16 KiB all-zero muted chunk.
        let captured_a = fs::read(&out_pcm).expect("read paced pacat pcm");
        let expected_prefix = pcm_to_le_bytes(&samples[..STREAM_CHUNK_FRAMES * 2]);
        assert!(
            captured_a.len() >= expected_prefix.len(),
            "captured len {} < 1 chunk",
            captured_a.len()
        );
        assert_eq!(
            &captured_a[..expected_prefix.len()],
            &expected_prefix[..],
            "pacat stream must begin cleanly at sample 0"
        );
        let seek_sample = 80_000usize; // frame 40 @ 24fps = 40 * 48000 / 24 = 80_000
        let expected_seek_slice = pcm_to_le_bytes(&samples[seek_sample * 2..(seek_sample + 256) * 2]);
        assert!(
            captured_a
                .windows(expected_seek_slice.len())
                .any(|w| w == expected_seek_slice.as_slice()),
            "pacat stream must contain audio starting from seek target frame 40"
        );
        let zero_chunk = vec![0u8; STREAM_CHUNK_FRAMES * 4];
        assert!(
            captured_a
                .windows(zero_chunk.len())
                .any(|w| w == zero_chunk.as_slice()),
            "muted period during pacat playback must emit silent zero PCM chunk"
        );

        // --- Part B: Loop playback [6, 12) (250ms loop) across fallback ---
        let _ = fs::remove_file(&pw_log);
        let _ = fs::remove_file(&pa_log);
        let _ = fs::remove_file(&release_file);
        let _ = fs::remove_file(&out_pcm);

        player.play_loop_frames(6, 12).expect("play loop [6, 12)");
        wait_for_buffered_write(
            &player,
            &pw_log,
            STREAM_CHUNK_FRAMES as u64,
            STREAM_CHUNK_FRAMES * 4,
        );
        fs::write(&release_file, b"go").expect("release loop pw-cat");

        assert!(
            wait_until(Duration::from_secs(3), || {
                player.state().backend == AudioSinkBackend::Pacat && player.loop_revolutions() >= 1
            }),
            "loop on pacat must complete >= 1 revolution; state={:?}",
            player.state()
        );
        let loop_frame = player.audio_clock_frame().expect("loop frame");
        assert!(
            (6..12).contains(&loop_frame),
            "loop frame {loop_frame} must stay inside [6, 12)"
        );
        assert!(player.state().is_playing);
        assert!(player.state().last_error.is_none());

        player.stop();
        assert!(!player.state().is_playing);
        let pa_pids_b = read_logged_pids(&pa_log);
        assert_eq!(pa_pids_b.len(), 1);
        assert!(wait_until(Duration::from_secs(1), || !is_pid_alive(
            pa_pids_b[0]
        )));

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn both_pwcat_and_pacat_fail_stops_with_error_no_retry_no_orphans() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("both_fail");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");
        let release_file = dir.join("release_pwcat");

        write_release_pwcat(&fakebin, &pw_log, &release_file);
        write_exec(
            &fakebin.join("pacat"),
            &format!("#!/bin/sh\necho \"$$\" >> '{}'\necho 'Connection failure: Connection refused' >&2\nexit 1\n", pa_log.display()),
        );

        let _env = PathGuard::prepend(&fakebin);

        let samples = make_tagged_stereo_pcm((PLAYBACK_SAMPLE_RATE as usize) * 2);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load pcm");
        let _release_guard = ReleaseOnDrop(release_file.clone());
        player.play_from_frame(0).expect("play");

        wait_for_buffered_write(
            &player,
            &pw_log,
            STREAM_CHUNK_FRAMES as u64,
            STREAM_CHUNK_FRAMES * 4,
        );
        fs::write(&release_file, b"go").expect("release pw-cat");

        assert!(
            wait_until(Duration::from_secs(3), || !player.state().is_playing),
            "player must stop when both pw-cat and pacat fail"
        );
        // Wait a little extra to prove it does NOT retry in a loop.
        thread::sleep(Duration::from_millis(120));

        let pw_pids = read_logged_pids(&pw_log);
        let pa_pids = read_logged_pids(&pa_log);
        assert_eq!(pw_pids.len(), 1, "pw-cat must run once without retrying");
        assert_eq!(pa_pids.len(), 1, "pacat must run once without retrying");

        let err = player
            .take_last_error()
            .expect("must record error when both backends fail");
        assert!(
            err.contains("pw-cat") && err.contains("Host is down"),
            "error should report pw-cat failure: {err}"
        );
        assert!(
            err.contains("pacat") && err.contains("Connection refused"),
            "error should report pacat fallback failure: {err}"
        );

        assert!(
            wait_until(Duration::from_secs(1), || {
                !is_pid_alive(pw_pids[0]) && !is_pid_alive(pa_pids[0])
            }),
            "no orphan processes may remain after double failure"
        );

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mid_playback_pwcat_drop_does_not_fallback_to_pacat() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("mid_drop");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");

        // Fake pw-cat actually plays/drains 8 chunks (128 KiB > 64 KiB pipe capacity) over ~320ms
        // before dying mid-stream.
        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nfor i in 1 2 3 4 5 6 7 8; do\n  dd bs=16384 count=1 of=/dev/null 2>/dev/null || break\n  sleep 0.04\ndone\necho 'pipewire stream broken mid-playback' >&2\nexit 1\n",
                pw_log.display(),
            ),
        );
        write_exec(
            &fakebin.join("pacat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\ncat >/dev/null\n",
                pa_log.display(),
            ),
        );

        let _env = PathGuard::prepend(&fakebin);

        let samples = make_tagged_stereo_pcm((PLAYBACK_SAMPLE_RATE as usize) * 4);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load pcm");
        player.play_from_frame(0).expect("play");

        assert!(
            wait_until(Duration::from_secs(3), || !player.state().is_playing),
            "mid-playback pw-cat death must stop playback"
        );

        let pw_pids = read_logged_pids(&pw_log);
        let pa_pids = read_logged_pids(&pa_log);
        assert_eq!(pw_pids.len(), 1, "pw-cat ran once");
        assert_eq!(
            pa_pids.len(),
            0,
            "mid-playback pw-cat drop must NOT fall back to pacat"
        );

        let err = player
            .take_last_error()
            .expect("mid-playback drop must surface error");
        assert!(
            err.contains("pw-cat") && err.contains("pipewire stream broken mid-playback"),
            "unexpected error: {err}"
        );
        assert!(wait_until(Duration::from_secs(1), || !is_pid_alive(
            pw_pids[0]
        )));

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hung_pwcat_and_normal_pwcat_do_not_trigger_pacat_and_play_never_blocks_caller() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("hung_and_normal");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");
        let release_hung = dir.join("release_hung");

        // --- Subcase 1: Normal pw-cat playback ---
        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  n=$(dd bs=16384 count=1 2>/dev/null | wc -c)\n  [ \"$n\" -eq 0 ] && break\n  sleep 0.05\ndone\n",
                pw_log.display(),
            ),
        );
        write_exec(
            &fakebin.join("pacat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\ncat >/dev/null\n",
                pa_log.display(),
            ),
        );

        let _env = PathGuard::prepend(&fakebin);

        let samples = make_tagged_stereo_pcm((PLAYBACK_SAMPLE_RATE as usize) * 3);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load pcm");

        let t0 = Instant::now();
        player.play_from_frame(0).expect("play normal");
        assert!(
            t0.elapsed() < Duration::from_millis(50),
            "play_from_frame must not block caller thread: {:?}",
            t0.elapsed()
        );
        thread::sleep(Duration::from_millis(250));
        assert!(player.state().is_playing);
        assert_eq!(player.state().backend, AudioSinkBackend::PwCat);
        assert!(player.state().last_error.is_none());
        assert_eq!(read_logged_pids(&pa_log).len(), 0);
        player.stop();
        assert!(!player.state().is_playing);

        // --- Subcase 2: Hung pw-cat (never reads stdin, never exits while playing) ---
        let _ = fs::remove_file(&pw_log);
        let _ = fs::remove_file(&pa_log);
        let _ = fs::remove_file(&release_hung);
        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nexit 1\n",
                pw_log.display(),
                release_hung.display(),
            ),
        );

        let t_hung = Instant::now();
        player.play_from_frame(0).expect("play hung");
        assert!(
            t_hung.elapsed() < Duration::from_millis(50),
            "play_from_frame must return immediately even when pw-cat hangs: {:?}",
            t_hung.elapsed()
        );
        thread::sleep(Duration::from_millis(250));
        assert!(player.state().is_playing);
        assert_eq!(player.state().backend, AudioSinkBackend::PwCat);
        assert!(player.state().last_error.is_none());
        assert_eq!(
            read_logged_pids(&pa_log).len(),
            0,
            "hung pw-cat must not spuriously fall back to pacat"
        );

        // Stop playback while releasing the hung process (simulating shutdown); stop_flag prevents
        // any spurious pacat spawn.
        let releaser = {
            let rel = release_hung.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(40));
                let _ = fs::write(&rel, b"done");
            })
        };
        player.stop();
        let _ = releaser.join();
        assert_eq!(
            read_logged_pids(&pa_log).len(),
            0,
            "stopping a hung pw-cat must never spawn pacat"
        );
        let pw_pids = read_logged_pids(&pw_log);
        assert_eq!(pw_pids.len(), 1);
        assert!(wait_until(Duration::from_secs(1), || !is_pid_alive(
            pw_pids[0]
        )));

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }
}
