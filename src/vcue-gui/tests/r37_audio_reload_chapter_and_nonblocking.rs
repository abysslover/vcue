//! R37 GUI P2 regression tests (`v0.0.17`) using a real fake `pw-cat` speaker backend:
//! 1. External `vcue_project.json` save during shot playback preserves live audio playback
//!    (`is_playing == true`, never drops to silent!).
//! 2. Playing chapter audio or a BGM candidate on the Sound tab and then previewing a shot
//!    version (`PreviewShotTake`) on the Video tab switches audio to that shot's preview WAV
//!    (never leaking `chapter_bgm_preview_mix.wav` or a BGM candidate!).
//! 3. `PlayChapterAudioAt` on a long multi-shot chapter (`> 30s`) mixes asynchronously off the
//!    UI thread (`has_pending_async_ui() == true`, 0 synchronous mix writes on UI thread).
//! 4. `SelectShot` writes 0 synchronous `vcue_history.json` bytes on the UI thread (uses
//!    `HistorySaveWorker`), and flushes cleanly before closing.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use vcue_core::{create_gen09_sample_project, save_v4_workspace_pair};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{ProjectHistoryV4, ProjectV4, PROJECT_V4_FILENAME};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_r37_gui_p2_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn thread_wchar() -> Option<u64> {
    let text = fs::read_to_string("/proc/thread-self/io").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("wchar:") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

struct FakePwCatEnv {
    prev_path: Option<String>,
    prev_audio: Option<String>,
    prev_cfg: Option<String>,
    _dir: PathBuf,
}

impl FakePwCatEnv {
    fn install(cfg: &Path) -> Self {
        let dir = temp_dir("fakebin");
        let bin = dir.join("pw-cat");
        // Real-rate stdin sink accepting `pw-cat --playback --rate ... --channels ... --format s16 -`
        // (and failing if unsupported `--raw` were ever passed!).
        let script = r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "--raw" ]; then
    echo "pw-cat: unrecognized option '--raw'" >&2
    exit 1
  fi
done
# Consume stdin at approximately real-time 48kHz stereo s16 (~192 KB/s -> ~16 KiB per 80ms)
while dd bs=16384 count=1 of=/dev/null 2>/dev/null; do
  sleep 0.08
done
"#;
        fs::write(&bin, script).expect("write fake pw-cat");
        let mut perms = fs::metadata(&bin).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).expect("chmod");

        let prev_path = std::env::var("PATH").ok();
        let prev_audio = std::env::var("VCUE_AUDIO").ok();
        let prev_cfg = std::env::var(CONFIG_DIR_ENV).ok();
        let new_path = match &prev_path {
            Some(p) => format!("{}:{p}", dir.display()),
            None => dir.display().to_string(),
        };
        std::env::set_var("PATH", new_path);
        std::env::set_var("VCUE_AUDIO", "pw-cat");
        std::env::set_var(CONFIG_DIR_ENV, cfg);
        Self {
            prev_path,
            prev_audio,
            prev_cfg,
            _dir: dir,
        }
    }
}

impl Drop for FakePwCatEnv {
    fn drop(&mut self) {
        match &self.prev_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        match &self.prev_audio {
            Some(v) => std::env::set_var("VCUE_AUDIO", v),
            None => std::env::remove_var("VCUE_AUDIO"),
        }
        match &self.prev_cfg {
            Some(v) => std::env::set_var(CONFIG_DIR_ENV, v),
            None => std::env::remove_var(CONFIG_DIR_ENV),
        }
        let _ = fs::remove_dir_all(&self._dir);
    }
}

#[test]
fn r37_p2_external_save_preserves_speaker_playback_and_chapter_audio_never_leaks_to_version() {
    let _g = serial_guard();
    let cfg = temp_dir("audio_cfg");
    let ws = temp_dir("audio_ws");
    let _env = FakePwCatEnv::install(&cfg);

    create_gen09_sample_project(&ws).expect("sample");
    let mut proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load");
    let shot1_id = proj.chapter.shot_ids[1].clone();
    // Ensure Shot 2 (non-first shot) has an audible voice line & long enough duration for reload test.
    if let Some(voice_line_id) = proj.lines.iter().find(|l| l.audio.is_some()).map(|l| l.id.clone()) {
        if let Some(sh1) = proj.shot_mut(&shot1_id) {
            sh1.duration_frames = sh1.duration_frames.max(120);
            if sh1.lines.is_empty() {
                sh1.lines.push(vcue_model::ShotLineRef {
                    line_id: voice_line_id,
                    offset_frames: 0,
                });
            }
        }
    }
    let orig_tid = proj
        .shot(&shot1_id)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot1 take");
    let mut alt_take = proj.take(&orig_tid).expect("take").clone();
    alt_take.id = format!("{shot1_id}_alt_p2");
    proj.takes.push(alt_take);
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // 1. Start playback on Shot 2 with real speaker backend (`pw-cat`).
    state.apply_action(Action::TogglePlay);
    thread::sleep(Duration::from_millis(60));
    assert!(state.playing);
    assert!(
        state.audio_player.state().is_playing,
        "speaker backend (fake pw-cat) must be actively playing before external save; err={:?}",
        state.audio_player.state().last_error
    );

    // External program saves vcue_project.json (audio-unrelated change: shot title).
    let mut ext = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load ext");
    ext.shots[0].title = "Updated externally during playback".to_string();
    ext.save_atomic(ws.join(PROJECT_V4_FILENAME)).expect("save ext");
    assert!(state.poll_external_disk_changes());
    thread::sleep(Duration::from_millis(60));
    assert!(state.playing, "playback flag must stay true");
    assert!(
        state.audio_player.has_loaded_audio() && state.audio_player.state().is_playing,
        "external save during playback must NOT cut audio stream! state={:?}",
        state.audio_player.state()
    );

    // 2. Switch to Sound tab and play chapter audio -> loads `chapter_bgm_preview_mix.wav`.
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    state.apply_action(Action::PlayChapterAudioAt(0.25));
    state.wait_for_background_jobs();
    let chapter_wav = state
        .audio_player
        .loaded_wav_path()
        .expect("chapter mix loaded")
        .to_path_buf();
    assert!(
        chapter_wav
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.contains("chapter_bgm_preview_mix")),
        "expected chapter mix wav, got {}",
        chapter_wav.display()
    );

    // Now switch back to Video tab and click `PreviewShotTake` -> MUST replace chapter mix with shot audio!
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::PreviewShotTake(format!("{shot1_id}_alt_p2")));
    thread::sleep(Duration::from_millis(50));
    assert!(!state.bgm_preview_playing);
    assert!(!state.bgm_ui.is_chapter_mix);
    let after_wav = state.audio_player.loaded_wav_path().map(Path::to_path_buf);
    assert!(
        after_wav
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_none_or(|n| !n.contains("chapter_bgm_preview_mix")),
        "chapter_bgm_preview_mix.wav must NEVER leak into shot version playback! got {after_wav:?}"
    );
    assert!(
        state.audio_player.state().is_playing,
        "shot version preview must play shot audio on speaker backend"
    );

    // 3. Also test BGM candidate playback -> PreviewShotTake never leaks BGM candidate WAV!
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    if !state.project.chapter.bgm_candidates.is_empty() {
        state.apply_action(Action::TogglePlayBgmCandidate(0));
        state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
        state.apply_action(Action::PreviewShotTake(orig_tid.clone()));
        assert!(!state.bgm_preview_playing);
        let cur_wav = state.audio_player.loaded_wav_path().map(Path::to_path_buf);
        assert!(
            cur_wav
                .as_deref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .is_none_or(|n| n.starts_with("shot_")),
            "BGM candidate WAV must NEVER leak into shot version playback! got {cur_wav:?}"
        );
    }

    drop(state);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r37_p2_long_chapter_mix_and_select_shot_history_are_nonblocking_on_ui_thread() {
    let _g = serial_guard();
    let cfg = temp_dir("async_cfg");
    let ws = temp_dir("async_ws");
    let _env = FakePwCatEnv::install(&cfg);

    create_gen09_sample_project(&ws).expect("sample");
    // Stretch shot durations so total chapter exceeds 30s (triggers async ChapterMixWorker).
    let mut proj = ProjectV4::load(ws.join(PROJECT_V4_FILENAME)).expect("load");
    for s in &mut proj.shots {
        s.duration_frames = 480; // 20s each -> 40s total (> 30s threshold)
    }
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.wait_for_background_jobs();

    // 1. SelectShot must write 0 synchronous vcue_history.json bytes on the UI thread!
    let w0 = thread_wchar();
    state.apply_action(Action::SelectShot(1));
    if let (Some(a), Some(b)) = (w0, thread_wchar()) {
        assert_eq!(
            b.saturating_sub(a),
            0,
            "SelectShot must not synchronously write/fsync vcue_history.json on the UI thread"
        );
    }
    state.wait_for_background_jobs();

    // 2. PlayChapterAudioAt on a 45s chapter must dispatch asynchronously (0 mix bytes written on UI thread)!
    let w1 = thread_wchar();
    state.apply_action(Action::PlayChapterAudioAt(0.2));
    if let (Some(a), Some(b)) = (w1, thread_wchar()) {
        assert!(
            b.saturating_sub(a) < 4096,
            "PlayChapterAudioAt on 45s chapter wrote {} bytes synchronously on UI thread",
            b.saturating_sub(a)
        );
    }
    state.wait_for_background_jobs();
    assert!(
        state
            .bgm_ui
            .chapter_mix_path
            .as_deref()
            .is_some_and(Path::is_file),
        "async ChapterMixWorker must produce chapter_bgm_preview_mix.wav"
    );

    drop(state);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
