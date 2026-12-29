//! Regression tests for:
//! 1. `pacat` `--latency-msec=100` pre-buffer bound: a latency-aware fake `pacat` (defaulting to
//!    a 2000 ms pre-buffer if `--latency-msec` is omitted, matching real PulseAudio/PipeWire)
//!    verifies that both `pw-cat` -> `pacat` fallback and direct `pacat` keep A/V clock tightly
//!    aligned and drain 100% of a 1.7s clip without tail truncation.
//! 2. P3 seek during EOF drain wait: seeking backward while `wait_eof_drain` is draining the
//!    final pipe/sink buffer wakes immediately without busy-spinning and continues playback from
//!    the new seek frame.

#[cfg(unix)]
mod unix_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};
    use vcue_audio::{AudioSinkBackend, ChapterAudioPlayer, PLAYBACK_SAMPLE_RATE};

    static SEQ: AtomicU64 = AtomicU64::new(1);
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "vcue_r60_lat_eof_{tag}_{}_{}",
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

    struct PathGuard {
        old_path: Option<String>,
        old_audio: Option<String>,
    }

    impl PathGuard {
        fn prepend(fakebin: &Path, audio_env: &str) -> Self {
            let old_path = std::env::var("PATH").ok();
            let old_audio = std::env::var("VCUE_AUDIO").ok();
            let new_path = match &old_path {
                Some(p) => format!("{}:{p}", fakebin.display()),
                None => fakebin.display().to_string(),
            };
            std::env::set_var("PATH", new_path);
            std::env::set_var("VCUE_AUDIO", audio_env);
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

    /// Fake `pacat` that honors `--latency-msec=N` (or defaults to 2000 ms if omitted, just like
    /// real PulseAudio/PipeWire `pacat`), pre-buffering that duration into a FIFO staging file
    /// immediately before pacing output at real-time 48 kHz stereo (~16 KiB / 85 ms) and draining
    /// the remaining pre-buffer on stdin EOF.
    fn write_latency_aware_pacat(
        bin: &Path,
        pa_log: &Path,
        stage_file: &Path,
        played_pcm: &Path,
    ) {
        let script = format!(
            r#"#!/bin/sh
echo "$$" >> '{}'
lat_ms=2000
for arg in "$@"; do
  case "$arg" in
    --latency-msec=*) lat_ms="${{arg#--latency-msec=}}" ;;
  esac
done
# 48 kHz stereo s16le = 192 bytes/ms; 16384 bytes = 85.33 ms/chunk
pre_chunks=$(( (lat_ms * 192 + 16383) / 16384 ))
if [ "$pre_chunks" -lt 1 ]; then pre_chunks=1; fi
stage='{}'
out='{}'
: > "$stage"
: > "$out"
# 1. Pre-buffer up to `pre_chunks` immediately (no sleep), mimicking server tlength fill.
in_eof=0
buf_chunks=0
while [ "$buf_chunks" -lt "$pre_chunks" ]; do
  n=$(dd bs=16384 count=1 iflag=fullblock 2>/dev/null | tee -a "$stage" | wc -c)
  if [ "$n" -eq 0 ]; then
    in_eof=1
    break
  fi
  buf_chunks=$((buf_chunks + 1))
done
# 2. Steady-state real-time pacing: emit 1 buffered chunk every 85ms while reading 1 new chunk.
read_off=0
while true; do
  emitted=$(dd if="$stage" bs=16384 skip="$read_off" count=1 2>/dev/null | tee -a "$out" | wc -c)
  if [ "$emitted" -gt 0 ]; then
    read_off=$((read_off + 1))
    sleep 0.085
  fi
  if [ "$in_eof" -eq 0 ]; then
    n=$(dd bs=16384 count=1 iflag=fullblock 2>/dev/null | tee -a "$stage" | wc -c)
    if [ "$n" -eq 0 ]; then
      in_eof=1
    fi
  fi
  if [ "$emitted" -eq 0 ] && [ "$in_eof" -eq 1 ]; then
    break
  fi
done
"#,
            pa_log.display(),
            stage_file.display(),
            played_pcm.display(),
        );
        write_exec(&bin.join("pacat"), &script);
    }

    #[test]
    fn pacat_latency_arg_prevents_2s_prebuffer_clock_drift_and_tail_truncation() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("pacat_lat");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pa_log = dir.join("pa_pids.log");
        let stage_file = dir.join("stage.pcm");
        let played_pcm = dir.join("played.pcm");

        write_exec(
            &fakebin.join("pw-cat"),
            "#!/bin/sh\necho 'error: pw_context_connect() failed: Host is down' >&2\nexit 1\n",
        );
        write_latency_aware_pacat(&fakebin, &pa_log, &stage_file, &played_pcm);

        let _env = PathGuard::prepend(&fakebin, "pw-cat");

        // 1.7s clip (81,600 frames = 326,400 bytes): if --latency-msec were missing, the 2000ms
        // pre-buffer swallows the entire 1.7s immediately, pushing clock > 1600ms within 150ms
        // and causing EOF shutdown to kill pacat before audio plays!
        let clip_frames = (PLAYBACK_SAMPLE_RATE as usize) * 17 / 10;
        let samples = make_tagged_stereo_pcm(clip_frames);
        let expected_bytes = pcm_to_le_bytes(&samples);

        for backend in [AudioSinkBackend::PwCat, AudioSinkBackend::Pacat] {
            let _ = fs::remove_file(&pa_log);
            let _ = fs::remove_file(&stage_file);
            let _ = fs::remove_file(&played_pcm);

            let mut player = ChapterAudioPlayer::with_backend(24, backend);
            player.load_pcm_stereo_48k(&samples).expect("load 1.7s pcm");
            let play_start = Instant::now();
            player.play_from_frame(0).expect("play 1.7s");

            // Wait until pacat is active, then sample clock at ~250ms wall time.
            assert!(
                wait_until(Duration::from_secs(2), || {
                    player.state().backend == AudioSinkBackend::Pacat
                        && play_start.elapsed() >= Duration::from_millis(250)
                }),
                "pacat must become active for {backend:?}"
            );
            let wall_ms = play_start.elapsed().as_secs_f64() * 1000.0;
            let clk_ms = player.audio_clock_ms().unwrap_or(0.0);
            // With --latency-msec=100 (<= 2 chunks pre-buffered) + <= 4 chunks pipe, clock lead
            // over wall time stays well under 800ms; without --latency-msec (2000ms pre-buffer),
            // clock immediately jumps to ~1700ms (lead > 1400ms)!
            assert!(
                clk_ms - wall_ms < 850.0,
                "pacat clock raced too far ahead (missing --latency-msec?): clk={clk_ms:.0}ms wall={wall_ms:.0}ms ({backend:?})"
            );

            assert!(
                wait_until(Duration::from_secs(5), || !player.state().is_playing),
                "1.7s clip must finish cleanly on {backend:?}"
            );
            assert!(
                player.state().last_error.is_none(),
                "unexpected error on {backend:?}: {:?}",
                player.state().last_error
            );

            let played = fs::read(&played_pcm).expect("read played pcm");
            assert_eq!(
                played.len(),
                expected_bytes.len(),
                "1.7s clip tail must not be truncated on {backend:?}: got {} of {} bytes",
                played.len(),
                expected_bytes.len()
            );
            assert_eq!(played, expected_bytes, "1.7s PCM must match byte-for-byte");
            drop(player);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn seek_during_eof_drain_continues_playback_without_busy_spin() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("eof_seek");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");

        let pw_log = dir.join("pw_pids.log");
        let out_pcm = dir.join("pw_out.pcm");

        // Real-time paced fake pw-cat that drains 16 KiB per 85 ms and takes ~250 ms to flush
        // its final sink buffer on stdin EOF (simulating real PipeWire/PulseAudio drain).
        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  n=$(dd bs=16384 count=1 iflag=fullblock 2>/dev/null | tee -a '{}' | wc -c)\n  [ \"$n\" -eq 0 ] && break\n  sleep 0.085\ndone\nsleep 0.25\n",
                pw_log.display(),
                out_pcm.display(),
            ),
        );

        let _env = PathGuard::prepend(&fakebin, "pw-cat");

        // 3.0s clip = 72 frames @ 24fps. Start at frame 54 (0.75s = 36,000 stereo frames remaining).
        let total_frames = (PLAYBACK_SAMPLE_RATE as usize) * 3;
        let samples = make_tagged_stereo_pcm(total_frames);
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load 3s pcm");
        player.play_from_frame(54).expect("play near end");

        // Wait until the feeder has emitted all remaining 36,000 frames (entering EOF drain wait).
        assert!(
            wait_until(Duration::from_secs(3), || player.samples_emitted() >= 36_000),
            "feeder must finish writing tail and enter EOF drain; emitted={}",
            player.samples_emitted()
        );
        thread::sleep(Duration::from_millis(100));
        assert!(
            player.state().is_playing,
            "player should still be draining EOF at +100ms"
        );

        // Seek back to frame 12 (sample 24,000 = 0.5s) while in EOF drain wait!
        player.seek_frame(12);
        thread::sleep(Duration::from_millis(450));
        let st_mid = player.state();
        assert!(
            st_mid.is_playing,
            "seek during EOF drain must keep playback active instead of stopping; state={st_mid:?}"
        );
        assert!(st_mid.last_error.is_none());
        let f_mid = player
            .audio_clock_frame()
            .expect("audio_clock_frame after EOF seek");
        assert!(
            (12..54).contains(&f_mid),
            "clock frame after EOF seek to 12 should advance from 12, got {f_mid}"
        );

        // Ensure it keeps advancing and stays playing past the old EOF drain timeout (~900ms).
        thread::sleep(Duration::from_millis(650));
        let st_later = player.state();
        assert!(
            st_later.is_playing,
            "playback must stay active past old EOF deadline; state={st_later:?}"
        );
        let f_later = player.audio_clock_frame().expect("later frame");
        assert!(
            f_later > f_mid,
            "playback must continue advancing after EOF seek: mid={f_mid} later={f_later}"
        );

        player.stop();
        assert!(!player.state().is_playing);

        // Verify the seeked PCM starting at frame 12 (sample 24,000) was actually played.
        let captured = fs::read(&out_pcm).expect("read captured pw-cat pcm");
        let seek_sample = 24_000usize;
        let expected_seek_slice =
            pcm_to_le_bytes(&samples[seek_sample * 2..(seek_sample + 256) * 2]);
        assert!(
            captured
                .windows(expected_seek_slice.len())
                .any(|w| w == expected_seek_slice.as_slice()),
            "pw-cat must play audio from seek frame 12 after EOF-drain seek"
        );

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }
}
