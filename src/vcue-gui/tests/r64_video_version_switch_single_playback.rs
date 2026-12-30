//! R64 (VCUE v0.0.53) regression tests for rapid Video tab (`5. Video`) version switching:
//! 1. Rapidly clicking/switching across 5 visually distinct versions (`PreviewShotTake`,
//!    `SelectTake`, `SelectCompareTake`) while playing with async decode latency guarantees:
//!    - Only the final version is active (`active_preview_take`, `proxy_take_id`, decoded pixel
//!      color matches the final take, zero stale frame bleed from earlier versions).
//!    - At most ONE audio sink process (`pw-cat`) is ever active at a time, and zero orphan
//!      processes remain after stop/drop.
//!    - `playhead_frame`, `sync_clock`, and `audio_player` stay 100% consistent.
//! 2. Competing playback vectors (`PlayChapterAudioAt` / `ChapterMixWorker`, BGM candidate
//!    preview, Watch continuous chapter mix, prior-shot audio) are cleanly cancelled/cleared
//!    across `PreviewShotTake`, `SelectTake`, `SelectCompareTake`, `SelectShot`, and tab switch.
//! 3. Clicking a valid version after a tampered version recovers cleanly (never poisoned by stale
//!    `TAMPERED_CANDIDATE_MSG`), and two takes sharing the same `video_path` maintain distinct
//!    `proxy_take_id` ownership.
//! 4. Version panel hit testing (`paint_shot_versions_panel`) resolves each click to exactly one
//!    unambiguous action (`PreviewShotTake` vs `SelectTake` vs `InsertVersionToRemark`).

use cosmic_text::{FontSystem, SwashCache};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::{render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    sha256_file, BgmCandidate, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4,
    QualityTier, Recipe, Repair, RepairAfter, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin,
    SCHEMA_PROJECT_V4,
};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join(format!("vcue_r64_ver_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn generate_solid_mp4(path: &Path, color: &str, secs: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir media");
    }
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=160x90:r=24:d={secs:.1}"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "12",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(st.success(), "ffmpeg failed for {}", path.display());
}

fn write_tone_wav(path: &Path, secs: f64, amp: f32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir audio");
    }
    let sr = 48_000usize;
    let total = (secs * sr as f64).round() as usize;
    write_wav_pcm16(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 1,
            samples: vec![amp; total],
        },
    )
    .expect("write wav");
}

struct FakePwCatEnv {
    prev_path: Option<String>,
    prev_audio: Option<String>,
    prev_cfg: Option<String>,
    dir: PathBuf,
    pid_log: PathBuf,
}

impl FakePwCatEnv {
    fn install(cfg: &Path) -> Self {
        let dir = temp_dir("fakebin");
        let pid_log = dir.join("pw_pids.log");
        let bin = dir.join("pw-cat");
        let script = format!(
            "#!/bin/sh\necho \"$$\" >> '{}'\nwhile true; do\n  n=$(dd bs=16384 count=1 2>/dev/null | wc -c)\n  [ \"$n\" -eq 0 ] && break\n  sleep 0.06\ndone\n",
            pid_log.display(),
        );
        fs::write(&bin, script).expect("write fake pw-cat");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin, perms).expect("chmod");
        }
        let prev_path = env::var("PATH").ok();
        let prev_audio = env::var("VCUE_AUDIO").ok();
        let prev_cfg = env::var(CONFIG_DIR_ENV).ok();
        let new_path = match &prev_path {
            Some(p) => format!("{}:{p}", dir.display()),
            None => dir.display().to_string(),
        };
        env::set_var("PATH", new_path);
        env::set_var("VCUE_AUDIO", "pw-cat");
        env::set_var(CONFIG_DIR_ENV, cfg);
        Self {
            prev_path,
            prev_audio,
            prev_cfg,
            dir,
            pid_log,
        }
    }

    fn live_pids(&self) -> Vec<u32> {
        fs::read_to_string(&self.pid_log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse::<u32>().ok())
            .filter(|&pid| {
                let p = PathBuf::from(format!("/proc/{pid}/stat"));
                fs::read_to_string(p).map(|s| !s.is_empty()).unwrap_or(false)
            })
            .collect()
    }
}

impl Drop for FakePwCatEnv {
    fn drop(&mut self) {
        match &self.prev_path {
            Some(v) => env::set_var("PATH", v),
            None => env::remove_var("PATH"),
        }
        match &self.prev_audio {
            Some(v) => env::set_var("VCUE_AUDIO", v),
            None => env::remove_var("VCUE_AUDIO"),
        }
        match &self.prev_cfg {
            Some(v) => env::set_var(CONFIG_DIR_ENV, v),
            None => env::remove_var(CONFIG_DIR_ENV),
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn make_take(ws: &Path, id: &str, shot_id: &str, rel: &str, frames: u32, seed: u64) -> Take {
    let sha = sha256_file(&ws.join(rel)).expect("hash mp4");
    Take {
        id: id.to_string(),
        shot_id: shot_id.to_string(),
        origin: TakeOrigin::Generated,
        video: FileRef {
            path: rel.to_string(),
            sha256: sha,
        },
        in_frame: 0,
        frame_count: frames,
        parent_take_id: None,
        repair_id: None,
        recipe: Some(Recipe {
            engine: "test".to_string(),
            workflow_sha: "wf".to_string(),
            prompt: "p".to_string(),
            seed,
            inputs: Vec::new(),
            role_inputs: Vec::new(),
        }),
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    }
}

fn avg_rgb(frame: &vcue_splice::RgbFrame) -> (u32, u32, u32) {
    let px = &frame.pixels;
    let count = (px.len() / 3).max(1) as u64;
    let (mut r, mut g, mut b) = (0u64, 0u64, 0u64);
    for chunk in px.chunks_exact(3) {
        r += chunk[0] as u64;
        g += chunk[1] as u64;
        b += chunk[2] as u64;
    }
    ((r / count) as u32, (g / count) as u32, (b / count) as u32)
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

fn build_multi_version_workspace(ws: &Path, shot_frames: u32) -> ProjectV4 {
    let secs = (shot_frames as f64) / 24.0;
    let s0_rel = "media/takes/s0_v1.mp4";
    generate_solid_mp4(&ws.join(s0_rel), "magenta", secs.min(2.0));

    let colors = [
        ("tk_v1", "red"),
        ("tk_v2", "green"),
        ("tk_v3", "blue"),
        ("tk_v4", "yellow"),
        ("tk_v5", "cyan"),
    ];
    let mut takes = vec![make_take(ws, "tk_s0_v1", "s0", s0_rel, shot_frames, 1)];
    for (idx, (tid, col)) in colors.iter().enumerate() {
        let rel = format!("media/takes/{tid}.mp4");
        generate_solid_mp4(&ws.join(&rel), col, secs.min(2.0));
        takes.push(make_take(ws, tid, "s1", &rel, shot_frames, 100 + idx as u64));
    }

    let v0_rel = "audio/l0.wav";
    let v1_rel = "audio/l1.wav";
    let bgm_rel = "audio/bgm_01.wav";
    write_tone_wav(&ws.join(v0_rel), 2.0, 0.25);
    write_tone_wav(&ws.join(v1_rel), 2.0, 0.18);
    write_tone_wav(&ws.join(bgm_rel), 4.0, 0.10);

    let v0_ref = FileRef::from_file(ws.join(v0_rel), v0_rel).expect("hash v0");
    let v1_ref = FileRef::from_file(ws.join(v1_rel), v1_rel).expect("hash v1");
    let bgm_ref = FileRef::from_file(ws.join(bgm_rel), bgm_rel).expect("hash bgm");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "r64_ch".to_string(),
            title: "R64 Single Playback".to_string(),
            fps: 24,
            width: 160,
            height: 90,
            shot_ids: vec!["s0".into(), "s1".into()],
            bgm_regions: vec![BgmRegion {
                id: "bgm_reg_1".to_string(),
                audio: bgm_ref.clone(),
                start: ShotAnchor {
                    shot_id: "s0".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "s1".to_string(),
                    offset_frames: shot_frames,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: Some("bgm_c1".to_string()),
                gain_db: -6.0,
                duck_db: -10.0,
                fade_in_ms: 200,
                fade_out_ms: 200,
            }],
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_c1".to_string(),
                label: "Theme 1".to_string(),
                audio: bgm_ref,
                seed: 1,
                prompt: String::new(),
                structure: String::new(),
                duration_sec: 4,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_c1".to_string()),
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "l0".to_string(),
                speaker: "Narrator".to_string(),
                text: "Shot 0".to_string(),
                tts_text: None,
                voice_id: String::new(),
                audio: Some(v0_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l1".to_string(),
                speaker: "Narrator".to_string(),
                text: "Shot 1".to_string(),
                tts_text: None,
                voice_id: String::new(),
                audio: Some(v1_ref),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "s0".to_string(),
                title: "Shot 0".to_string(),
                direction: "First".to_string(),
                duration_frames: shot_frames,
                lines: vec![ShotLineRef {
                    line_id: "l0".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_s0_v1".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: None,
            },
            Shot {
                id: "s1".to_string(),
                title: "Shot 1".to_string(),
                direction: "Multi versions".to_string(),
                duration_frames: shot_frames,
                lines: vec![ShotLineRef {
                    line_id: "l1".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: Some("tk_v1".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: None,
            },
        ],
        takes,
        repairs: vec![Repair {
            id: "rep_s1".to_string(),
            base_take_id: "tk_v1".to_string(),
            defect: [4, 16],
            before_frame: 2,
            after: RepairAfter::KeepAfter { frame: 18 },
            instruction: "fix".to_string(),
            candidate_take_ids: vec!["tk_v2".to_string(), "tk_v5".to_string()],
            chosen_take_id: None,
        }],
        sets: Vec::new(),
    };
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save ws");
    proj
}

#[test]
fn r64_rapid_version_clicks_single_audio_sink_and_zero_stale_frame_bleed() {
    let _g = serial_guard();
    let cfg = temp_dir("rapid_cfg");
    let ws = temp_dir("rapid_ws");
    let env_guard = FakePwCatEnv::install(&cfg);

    build_multi_version_workspace(&ws, 48);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // Inject async worker delay so earlier versions' ProxyPrefetcher decodes are in flight when
    // rapidly clicking across 5 versions!
    state.set_async_io_test_delay(Duration::from_millis(70));

    let sequence = [
        Action::PreviewShotTake("tk_v1".to_string()),
        Action::PreviewShotTake("tk_v2".to_string()),
        Action::SelectTake("tk_v3".to_string()),
        Action::PreviewShotTake("tk_v4".to_string()),
        Action::SelectCompareTake(2), // tk_v5 (cyan) in rep_s1
        Action::PreviewShotTake("tk_v5".to_string()),
    ];

    for (step, act) in sequence.into_iter().enumerate() {
        state.apply_action(act);
        state.tick_playback(42.0);
        thread::sleep(Duration::from_millis(20));
        let alive = env_guard.live_pids();
        assert!(
            alive.len() <= 1,
            "step {step}: multiple audio sink processes active simultaneously! alive={alive:?}"
        );
    }

    state.set_async_io_test_delay(Duration::ZERO);
    state.wait_for_background_jobs();
    state.poll_background_tasks();

    assert!(state.playing);
    assert!(!state.bgm_preview_playing);
    assert!(!state.v0.chapter_audio_loaded);
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some("tk_v5"),
        "only final clicked version tk_v5 must be active"
    );
    assert_eq!(
        state.proxy_take_id.as_deref(),
        Some("tk_v5"),
        "proxy_take_id must belong exclusively to final version tk_v5"
    );

    // Verify decoded pixels are genuinely cyan (tk_v5: low R, high G, high B), NOT red/green/blue/yellow!
    let frame = state
        .current_proxy_frame()
        .expect("tk_v5 frame must be decoded");
    let (r, g, b) = avg_rgb(frame);
    assert!(
        r < 80 && g > 170 && b > 170,
        "expected cyan pixels from tk_v5 (zero stale bleed from earlier versions), got RGB=({r},{g},{b})"
    );

    // Verify audio player is streaming ONLY shot_s1_mix.wav on a single sink process.
    let wav_name = state
        .audio_player
        .loaded_wav_path()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    assert_eq!(wav_name, "shot_s1_mix.wav");
    assert!(state.audio_player.state().is_playing);
    let alive_final = env_guard.live_pids();
    assert!(
        alive_final.len() <= 1,
        "expected at most 1 live pw-cat process, got {alive_final:?}"
    );
    assert!(
        state.audio_player.state().last_error.is_none(),
        "unexpected audio error: {:?}",
        state.audio_player.state().last_error
    );

    // Verify playhead_frame, sync_clock, and audio_player stay consistent on ticks.
    let tl = state.chapter_timeline();
    let expected_g = tl.global_of(state.selected_shot, state.playhead_frame);
    assert_eq!(state.sync_clock.video_frame as u32, expected_g);

    // Stop playback and drop state -> zero orphan pw-cat processes!
    state.apply_action(Action::CancelActive);
    assert!(!state.playing);
    assert!(
        wait_until(Duration::from_secs(1), || env_guard.live_pids().is_empty()),
        "zero orphan pw-cat processes may remain after CancelActive: {:?}",
        env_guard.live_pids()
    );

    drop(state);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r64_bgm_and_chapter_mix_cancelled_across_preview_select_compare_and_select_shot() {
    let _g = serial_guard();
    let cfg = temp_dir("mix_cfg");
    let ws = temp_dir("mix_ws");
    let env_guard = FakePwCatEnv::install(&cfg);

    // 2 shots x 400f (16.7s each -> 33.3s > 30s threshold) so ChapterMixWorker runs asynchronously!
    build_multi_version_workspace(&ws, 400);
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.wait_for_background_jobs();

    // 1. Start async PlayChapterAudioAt on Sound tab (held off-thread), switch to Video, click SelectTake:
    state.set_chapter_mix_test_hold(true);
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    state.apply_action(Action::PlayChapterAudioAt(0.2));
    assert!(state.bgm_preview_playing);
    assert!(state.bgm_ui.is_chapter_mix);
    assert!(state.is_chapter_mix_busy());

    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    assert!(!state.bgm_preview_playing, "SelectShot must stop BGM/chapter preview");
    assert!(!state.is_chapter_mix_busy(), "SelectShot must cancel in-flight ChapterMixWorker");

    // Re-trigger held chapter mix, switch to Video WITHOUT SelectShot, then click SelectTake directly:
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    state.apply_action(Action::PlayChapterAudioAt(0.3));
    assert!(state.bgm_preview_playing && state.is_chapter_mix_busy());
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectTake("tk_v2".to_string()));
    assert!(!state.bgm_preview_playing, "SelectTake must clear bgm_preview_playing");
    assert!(!state.bgm_ui.is_chapter_mix, "SelectTake must clear is_chapter_mix");
    assert!(!state.is_chapter_mix_busy(), "SelectTake must cancel ChapterMixWorker");
    state.set_chapter_mix_test_hold(false);
    state.wait_for_background_jobs();
    assert!(
        state
            .audio_player
            .loaded_wav_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_none_or(|n| !n.contains("chapter_bgm_preview_mix")),
        "cancelled chapter mix must NEVER hijack audio_player after SelectTake"
    );

    // 2. Start BGM candidate preview on Sound tab -> switch to Video -> SelectCompareTake must stop it!
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    state.apply_action(Action::TogglePlayBgmCandidate(0));
    assert!(state.bgm_preview_playing);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectCompareTake(1));
    assert!(!state.bgm_preview_playing, "SelectCompareTake must clear bgm_preview_playing");
    assert!(
        !state.audio_player.state().is_playing,
        "BGM candidate audio must stop when SelectCompareTake runs while video is paused"
    );
    assert!(
        !state.audio_player.has_loaded_audio(),
        "stale BGM candidate WAV must be unloaded on SelectCompareTake"
    );

    // 3. Play Shot 0 (loads shot_s0_mix.wav) -> switch to Shot 1 -> PreviewShotTake must play shot_s1_mix.wav!
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::TogglePlay);
    assert_eq!(
        state
            .audio_player
            .loaded_wav_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("shot_s0_mix.wav")
    );
    state.apply_action(Action::SelectShot(1));
    state.apply_action(Action::PreviewShotTake("tk_v4".to_string()));
    assert_eq!(
        state
            .audio_player
            .loaded_wav_path()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("shot_s1_mix.wav"),
        "PreviewShotTake on Shot 1 must load shot_s1_mix.wav, never shot_s0_mix.wav"
    );

    // 4. Start held Watch chapter mix -> switch to Video tab -> worker must be cancelled!
    state.apply_action(Action::CancelActive);
    state.set_chapter_mix_test_hold(true);
    state.apply_action(Action::SelectTab(WorkbenchTab::Main as usize));
    state.apply_action(Action::TogglePlay);
    assert!(state.is_chapter_mix_busy());
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert!(
        !state.is_chapter_mix_busy(),
        "leaving Watch tab for Video tab must cancel in-flight Watch ChapterMixWorker"
    );
    state.set_chapter_mix_test_hold(false);

    state.apply_action(Action::CancelActive);
    assert!(
        wait_until(Duration::from_secs(1), || env_guard.live_pids().is_empty()),
        "zero orphan pw-cat processes: {:?}",
        env_guard.live_pids()
    );

    drop(state);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r64_valid_version_recovers_after_tampered_click_and_panel_hits_are_unambiguous() {
    let _g = serial_guard();
    let cfg = temp_dir("tamper_cfg");
    let ws = temp_dir("tamper_ws");
    let _env_guard = FakePwCatEnv::install(&cfg);

    let mut proj = build_multi_version_workspace(&ws, 48);
    // Add an alias take sharing the same file as tk_v3 to verify take_id-aware proxy ownership.
    let mut alias = proj.take("tk_v3").expect("tk_v3").clone();
    alias.id = "tk_v3_alias".to_string();
    proj.takes.push(alias);
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save ws");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.apply_action(Action::SelectShot(1));
    state.wait_for_background_jobs();

    // Tamper tk_v2 on disk and preview it -> must stop playback and reject frames.
    fs::write(ws.join("media/takes/tk_v2.mp4"), b"corrupt-bytes").expect("tamper");
    state.apply_action(Action::PreviewShotTake("tk_v2".to_string()));
    state.wait_for_background_jobs();
    assert!(!state.playing);
    assert!(state.current_proxy_frame().is_none());

    // Immediately clicking valid tk_v3 (blue) MUST recover and play cleanly!
    state.apply_action(Action::PreviewShotTake("tk_v3".to_string()));
    state.wait_for_background_jobs();
    assert!(
        state.playing,
        "valid version click after tampered click must resume playback, status={}",
        state.status_line
    );
    assert_eq!(state.proxy_take_id.as_deref(), Some("tk_v3"));
    let (r, g, b) = avg_rgb(state.current_proxy_frame().expect("tk_v3 frame"));
    assert!(
        r < 80 && g < 80 && b > 170,
        "expected blue pixels from tk_v3, got RGB=({r},{g},{b})"
    );

    // Switching to tk_v3_alias (same video_path, different take_id) must update proxy_take_id!
    state.apply_action(Action::PreviewShotTake("tk_v3_alias".to_string()));
    state.wait_for_background_jobs();
    assert_eq!(state.proxy_take_id.as_deref(), Some("tk_v3_alias"));
    assert!(state.current_proxy_frame().is_some());

    // Verify paint_shot_versions_panel hit testing resolves card vs choose vs remark unambiguously.
    let mut controls = Controls::default();
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1366, 840);

    let preview_hit = controls
        .hits
        .iter()
        .find(|h| h.action == Action::PreviewShotTake("tk_v4".to_string()))
        .expect("tk_v4 preview card hit")
        .rect;
    let select_hit = controls
        .hits
        .iter()
        .find(|h| h.action == Action::SelectTake("tk_v4".to_string()))
        .expect("tk_v4 select button hit")
        .rect;
    let remark_hit = controls
        .hits
        .iter()
        .find(|h| h.action == Action::InsertVersionToRemark("tk_v4".to_string()))
        .expect("tk_v4 remark button hit")
        .rect;

    // Clicking top-left of card resolves strictly to PreviewShotTake (not SelectTake).
    assert_eq!(
        controls.hit_at(preview_hit[0] + 10.0, preview_hit[1] + 10.0),
        Some(Action::PreviewShotTake("tk_v4".to_string()))
    );
    // Clicking center of SelectTake button resolves strictly to SelectTake.
    assert_eq!(
        controls.hit_at(
            (select_hit[0] + select_hit[2]) * 0.5,
            (select_hit[1] + select_hit[3]) * 0.5,
        ),
        Some(Action::SelectTake("tk_v4".to_string()))
    );
    // Clicking center of Remark button resolves strictly to InsertVersionToRemark.
    assert_eq!(
        controls.hit_at(
            (remark_hit[0] + remark_hit[2]) * 0.5,
            (remark_hit[1] + remark_hit[3]) * 0.5,
        ),
        Some(Action::InsertVersionToRemark("tk_v4".to_string()))
    );

    state.apply_action(Action::CancelActive);
    drop(state);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
