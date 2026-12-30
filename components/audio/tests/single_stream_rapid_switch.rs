//! Regression tests for single-stream audio sink guarantees under rapid play/switch/stop
//! operations (`ChapterAudioPlayer` + `ChildProcessGuard` tracked PID stop-kill).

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
        write_wav_pcm16, AudioSinkBackend, ChapterAudioPlayer, WavAudio, PLAYBACK_SAMPLE_RATE,
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let d = base.join(format!("vcue_audio_single_{tag}_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("mkdir");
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

    fn read_logged_pids(log_path: &Path) -> Vec<u32> {
        fs::read_to_string(log_path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse::<u32>().ok())
            .collect()
    }

    fn is_pid_alive(pid: u32) -> bool {
        let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
        fs::read_to_string(stat_path)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }

    fn live_pids(log_path: &Path) -> Vec<u32> {
        read_logged_pids(log_path)
            .into_iter()
            .filter(|&pid| is_pid_alive(pid))
            .collect()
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

    #[test]
    fn rapid_play_switch_never_overlaps_two_sink_processes_and_leaves_zero_orphans() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("rapid");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");
        let pw_log = dir.join("pw_pids.log");

        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  n=$(dd bs=16384 count=1 2>/dev/null | wc -c)\n  [ \"$n\" -eq 0 ] && break\n  sleep 0.08\ndone\n",
                pw_log.display(),
            ),
        );
        let _env = PathGuard::prepend(&fakebin);

        let wav_a = dir.join("shot_a.wav");
        let wav_b = dir.join("shot_b.wav");
        write_wav_pcm16(
            &wav_a,
            &WavAudio {
                sample_rate: PLAYBACK_SAMPLE_RATE,
                channels: 2,
                samples: vec![0.15f32; PLAYBACK_SAMPLE_RATE as usize * 4 * 2],
            },
        )
        .expect("write wav_a");
        write_wav_pcm16(
            &wav_b,
            &WavAudio {
                sample_rate: PLAYBACK_SAMPLE_RATE,
                channels: 2,
                samples: vec![-0.15f32; PLAYBACK_SAMPLE_RATE as usize * 4 * 2],
            },
        )
        .expect("write wav_b");

        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        for i in 0..10u32 {
            let wav = if i % 2 == 0 { &wav_a } else { &wav_b };
            let t0 = Instant::now();
            player.load_wav(wav).expect("load wav");
            player.play_from_frame(i * 3).expect("play");
            assert!(
                t0.elapsed() < Duration::from_millis(250),
                "rapid switch #{i} stalled for {:?}",
                t0.elapsed()
            );
            thread::sleep(Duration::from_millis(25));
            let alive = live_pids(&pw_log);
            assert!(
                alive.len() <= 1,
                "at most 1 pw-cat process may be alive at switch #{i}, found: {alive:?}"
            );
        }

        assert!(
            wait_until(Duration::from_secs(2), || live_pids(&pw_log).len() == 1),
            "final playback should have exactly 1 live pw-cat process"
        );
        assert!(player.state().is_playing);
        assert!(
            player.state().last_error.is_none(),
            "rapid switches must not record spurious audio errors: {:?}",
            player.state().last_error
        );

        player.stop();
        assert!(!player.state().is_playing);
        assert!(
            wait_until(Duration::from_secs(1), || live_pids(&pw_log).is_empty()),
            "stop() must reap every pw-cat child, lingering: {:?}",
            live_pids(&pw_log)
        );

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_and_switch_immediately_unblock_hung_audio_sink_without_deadlock() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("hung_unblock");
        let fakebin = dir.join("bin");
        fs::create_dir_all(&fakebin).expect("mkdir bin");
        let pw_log = dir.join("pw_pids.log");
        let pa_log = dir.join("pa_pids.log");

        // Hung pw-cat: never reads stdin and sleeps indefinitely (blocks feeder `write_all`).
        write_exec(
            &fakebin.join("pw-cat"),
            &format!(
                "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do sleep 1; done\n",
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

        let samples = vec![1200i16; PLAYBACK_SAMPLE_RATE as usize * 3 * 2];
        let mut player = ChapterAudioPlayer::with_backend(24, AudioSinkBackend::PwCat);
        player.load_pcm_stereo_48k(&samples).expect("load pcm");

        player.play_from_frame(0).expect("play hung 1");
        assert!(
            wait_until(Duration::from_secs(2), || !read_logged_pids(&pw_log).is_empty()),
            "hung pw-cat #1 must spawn"
        );
        // Let feeder fill the 8 KiB pipe and block inside `write_all`.
        thread::sleep(Duration::from_millis(60));

        // Rapidly switching playback MUST kill & reap hung pw-cat #1 without deadlocking!
        let t_sw = Instant::now();
        player.play_from_frame(12).expect("play hung 2");
        assert!(
            t_sw.elapsed() < Duration::from_millis(500),
            "play_from_frame must immediately kill/reap hung previous sink: {:?}",
            t_sw.elapsed()
        );
        assert!(
            wait_until(Duration::from_secs(2), || read_logged_pids(&pw_log).len() == 2),
            "hung pw-cat #2 must spawn"
        );
        let pids = read_logged_pids(&pw_log);
        assert!(
            !is_pid_alive(pids[0]),
            "hung pw-cat #1 (pid {}) must already be reaped when #2 starts",
            pids[0]
        );

        let t_stop = Instant::now();
        player.stop();
        assert!(
            t_stop.elapsed() < Duration::from_millis(500),
            "stop() must immediately unblock hung sink without waiting: {:?}",
            t_stop.elapsed()
        );
        assert_eq!(
            read_logged_pids(&pa_log).len(),
            0,
            "stopping hung pw-cat must never trigger pacat fallback"
        );
        assert!(
            wait_until(Duration::from_secs(1), || live_pids(&pw_log).is_empty()),
            "zero hung pw-cat orphans may survive stop(): {:?}",
            live_pids(&pw_log)
        );

        drop(player);
        let _ = fs::remove_dir_all(&dir);
    }
}
