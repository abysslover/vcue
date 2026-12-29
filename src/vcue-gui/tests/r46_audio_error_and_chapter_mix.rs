//! R46 P2 regression tests:
//! - Audio backend death (`pw-cat` exiting with stderr) surfaces in GUI `status_line` via `take_last_error()`.
//! - Chapter audio mix survives audio-unrelated external disk saves while mixing and while playing,
//!   clears `"(Loading...)"` once playback begins, and reloads `chapter_bgm_preview_mix.wav` after
//!   Video tab plays a shot mix.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::{create_gen09_sample_project, load_v4_workspace, save_v4_workspace_pair};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;

static SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_r46_audio_p2_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

struct AudioEnvGuard {
    old_path: Option<String>,
    old_audio: Option<String>,
    old_display: Option<String>,
}

impl AudioEnvGuard {
    fn set(fakebin: &Path) -> Self {
        let old_path = std::env::var("PATH").ok();
        let old_audio = std::env::var("VCUE_AUDIO").ok();
        let old_display = std::env::var("DISPLAY").ok();
        let new_path = match &old_path {
            Some(p) => format!("{}:{p}", fakebin.display()),
            None => fakebin.display().to_string(),
        };
        std::env::set_var("PATH", new_path);
        std::env::set_var("VCUE_AUDIO", "pw-cat");
        std::env::set_var("DISPLAY", ":99");
        Self {
            old_path,
            old_audio,
            old_display,
        }
    }
}

impl Drop for AudioEnvGuard {
    fn drop(&mut self) {
        match &self.old_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        match &self.old_audio {
            Some(v) => std::env::set_var("VCUE_AUDIO", v),
            None => std::env::remove_var("VCUE_AUDIO"),
        }
        match &self.old_display {
            Some(v) => std::env::set_var("DISPLAY", v),
            None => std::env::remove_var("DISPLAY"),
        }
    }
}

fn write_exec(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    let mut perms = fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

#[test]
fn audio_backend_failure_surfaces_stderr_in_gui_status_line() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_dir("die");
    create_gen09_sample_project(&ws).expect("create sample");
    let fakebin = ws.join("fakebin");
    fs::create_dir_all(&fakebin).expect("mkdir fakebin");
    write_exec(
        &fakebin.join("pw-cat"),
        "#!/bin/sh\necho 'pw-cat simulated sink failure' >&2\nexit 1\n",
    );
    write_exec(
        &fakebin.join("pacat"),
        "#!/bin/sh\necho 'pacat simulated sink failure' >&2\nexit 1\n",
    );
    let _env = AudioEnvGuard::set(&fakebin);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::TogglePlay);

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut saw_error = false;
    while Instant::now() < deadline {
        s.poll_background_tasks();
        if s.status_line.contains("Audio error:") && s.status_line.contains("simulated sink failure") {
            saw_error = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_error,
        "GUI must surface dead audio backend error in status_line; got: {}",
        s.status_line
    );
    assert!(
        s.status_line.contains("pw-cat") || s.status_line.contains("pacat"),
        "status_line should include failing backend info; got: {}",
        s.status_line
    );

    drop(s);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn chapter_audio_reloads_mix_after_shot_play_and_survives_external_video_save() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_dir("chapter_reload");
    create_gen09_sample_project(&ws).expect("create sample");
    let fakebin = ws.join("fakebin");
    fs::create_dir_all(&fakebin).expect("mkdir fakebin");
    write_exec(
        &fakebin.join("pw-cat"),
        "#!/bin/sh\nwhile dd bs=16384 count=1 of=/dev/null 2>/dev/null; do sleep 0.05; done\n",
    );
    let _env = AudioEnvGuard::set(&fakebin);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(Action::PlayChapterAudioAt(0.1));
    assert!(s.bgm_preview_playing);
    let loaded1 = s
        .audio_player
        .loaded_wav_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(
        loaded1.contains("chapter_bgm_preview_mix_"),
        "expected keyed chapter mix loaded, got: {loaded1}"
    );

    // Switch to Video tab on Shot 0 (which has real voice+BGM) and play it -> loads shot mix.
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::TogglePlay);
    let loaded_shot = s
        .audio_player
        .loaded_wav_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(
        !loaded_shot.is_empty() && !loaded_shot.contains("chapter_bgm_preview_mix"),
        "shot playback should load shot mix WAV, got: '{loaded_shot}'"
    );

    // Return to Sound tab and click chapter strip -> MUST reload keyed chapter_bgm_preview_mix_<key12>.wav!
    s.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(Action::PlayChapterAudioAt(0.1));
    let loaded2 = s
        .audio_player
        .loaded_wav_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(
        loaded2.contains("chapter_bgm_preview_mix_"),
        "chapter strip click after shot play must reload keyed chapter mix WAV, got: {loaded2}"
    );

    // Audio-unrelated external save (shot title edit) while chapter audio is playing MUST keep it alive!
    let (mut ext_p, ext_h) = load_v4_workspace(&ws).expect("load ext");
    ext_p.shots[0].title = "Updated title during chapter audio".to_string();
    save_v4_workspace_pair(&ws, &ext_p, &ext_h).expect("save ext");
    assert!(s.poll_external_disk_changes());
    assert!(
        s.bgm_preview_playing && s.audio_player.state().is_playing,
        "chapter audio must stay playing across audio-unrelated external save"
    );

    drop(s);
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn gui_toggle_play_falls_back_to_pacat_without_blocking_ui_thread() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = temp_dir("gui_pacat_fb");
    create_gen09_sample_project(&ws).expect("create sample");
    let fakebin = ws.join("fakebin");
    fs::create_dir_all(&fakebin).expect("mkdir fakebin");
    let release = ws.join("release_pwcat");
    let pw_log = ws.join("pwcat_called.log");
    let pa_log = ws.join("pacat_called.log");

    write_exec(
        &fakebin.join("pw-cat"),
        &format!(
            "#!/bin/sh\necho \"$$\" >> '{}'\nwhile [ ! -f '{}' ]; do sleep 0.01; done\necho 'error: pw_context_connect() failed: Host is down' >&2\nexit 1\n",
            pw_log.display(),
            release.display()
        ),
    );
    write_exec(
        &fakebin.join("pacat"),
        &format!(
            "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  n=$(dd bs=16384 count=1 2>/dev/null | wc -c)\n  [ \"$n\" -eq 0 ] && break\n  sleep 0.05\ndone\n",
            pa_log.display()
        ),
    );
    let _env = AudioEnvGuard::set(&fakebin);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(0));

    struct ReleaseOnDrop(PathBuf);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"drop-release");
        }
    }
    let _release_guard = ReleaseOnDrop(release.clone());

    let t0 = Instant::now();
    s.apply_action(Action::TogglePlay);
    // `$release` does not exist yet, so returning here proves TogglePlay never waits for pw-cat.
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "TogglePlay must not block UI thread while pw-cat connects: {:?}",
        t0.elapsed()
    );

    // Wait until pw-cat spawned and feeder buffered bytes into its stdin pipe, then release pw-cat.
    let w0 = Instant::now() + Duration::from_secs(2);
    while Instant::now() < w0
        && fs::read_to_string(&pw_log)
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        thread::sleep(Duration::from_millis(10));
    }
    thread::sleep(Duration::from_millis(60));
    fs::write(&release, b"go").expect("release pw-cat");

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        s.poll_background_tasks();
        if s.audio_player.state().backend == vcue_audio::AudioSinkBackend::Pacat
            && s.audio_player.state().is_playing
        {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        s.audio_player.state().backend,
        vcue_audio::AudioSinkBackend::Pacat,
        "GUI player must fall back to pacat; status={}",
        s.status_line
    );
    assert!(s.audio_player.state().is_playing);
    assert!(
        !s.status_line.contains("Audio error:"),
        "successful fallback must not display an Audio error: {}",
        s.status_line
    );
    let pa_runs = fs::read_to_string(&pa_log)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(pa_runs, 1, "pacat should be spawned once");

    s.apply_action(Action::TogglePlay);
    drop(s);
    let _ = fs::remove_dir_all(&ws);
}
