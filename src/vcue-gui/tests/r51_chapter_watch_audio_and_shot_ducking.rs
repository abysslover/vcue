//! R51 (`v0.0.33`, User Bug #3 P1 + dead-PID `.tmp` cleanup P3) regression tests:
//! 1. Multi-shot chapter with one frequency-chirp BGM region spanning 3 shots + God-speech line
//!    in the middle shot:
//!    - Watch (`0. Watch`, `ReviewLoopMode::Chapter`) loads the full chapter mix WAV
//!      (`chapter_bgm_preview_mix_<key12>.wav`, `v0.chapter_audio_loaded == true`) whose PCM
//!      samples match `export_v4_chapter_with_mode` (`export_master.wav`) at every timestamp
//!      (Shot 1, Shot 2 God-speech ducking, Shot 3 continuous BGM — never restarting at 0s!).
//!    - Crossing shot boundaries never stops, reloads, or rewinds the audio stream.
//!    - Starting from a middle shot, scrubbing/seeking, `1/2x -> 1x` restore, unmuting during
//!      playback, and editing right before playback all start/resume at the exact global frame.
//! 2. Per-shot preview (`shot_<id>_mix.wav`, Video tab / CurrentShot mode):
//!    - Middle shot advances `source_in_ms` by `(ov_s - rs)/fps`, applies shot-local God-speech
//!      ducking (`mute_windows`), and omits mid-region `fade_in_ms`/`fade_out_ms`, matching the
//!      exported chapter slice.
//!    - `shot_<id>_mix.wav` cache invalidates and regenerates when BGM region position or
//!      God-speech windows change.
//! 3. Long (`> 30s`) Watch chapter playback mixes asynchronously off the UI thread without
//!    stalling and attaches live chapter audio as soon as `ChapterMixDone` arrives.
//! 4. P3: Stale `.chapter_bgm_preview_mix_*.wav.tmp.<dead_pid>.<seq>` files from dead PIDs are
//!    cleaned up while live-PID `.tmp` files are strictly preserved.

use std::env;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::{read_wav_file, write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    export_v4_chapter_with_mode, save_v4_workspace_pair, ExportMode, ReviewLoopMode,
};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    BgmMixConfig, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier,
    Shot, ShotAnchor, ShotLineRef,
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
    let d = base.join(format!("vcue_r51_audio_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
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
        let script = r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "--raw" ]; then
    echo "pw-cat: unrecognized option '--raw'" >&2
    exit 1
  fi
done
while dd bs=16384 count=1 of=/dev/null 2>/dev/null; do
  sleep 0.08
done
"#;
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
            _dir: dir,
        }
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
        let _ = fs::remove_dir_all(&self._dir);
    }
}

/// Write a 9-second stereo linear frequency chirp (220 Hz -> 880 Hz) so every second has a
/// completely distinct waveform, immediately catching any `source_in_ms` reset or restart!
fn write_chirp_bgm_wav(path: &Path, dur_sec: f64) {
    let sr = 48_000usize;
    let total = (dur_sec * sr as f64).round() as usize;
    let mut samples = Vec::with_capacity(total * 2);
    let mut phase = 0.0f64;
    for i in 0..total {
        let t = i as f64 / sr as f64;
        let freq = 220.0 + 70.0 * t; // rises monotonically across the whole piece
        phase += (TAU as f64) * freq / (sr as f64);
        let v = (phase.sin() * 0.45) as f32;
        samples.push(v);
        samples.push(v * 0.9);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir bgm");
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 2,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write chirp bgm");
}

fn write_voice_tone_wav(path: &Path, dur_sec: f64, freq_hz: f32) {
    let sr = 48_000usize;
    let total = (dur_sec * sr as f64).round() as usize;
    let samples: Vec<f32> = (0..total)
        .map(|i| 0.35 * (TAU * freq_hz * (i as f32 / sr as f32)).sin())
        .collect();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir voice");
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write voice");
}

fn build_three_shot_bgm_god_workspace(ws: &Path, shot_frames: u32, bgm_dur_sec: f64) -> ProjectV4 {
    let bgm_rel = "audio/bgm/chirp_span.wav";
    let v_narr_rel = "audio/lines/narr_01.wav";
    let v_god_rel = "audio/lines/god_02.wav";
    write_chirp_bgm_wav(&ws.join(bgm_rel), bgm_dur_sec);
    write_voice_tone_wav(&ws.join(v_narr_rel), 1.0, 310.0);
    write_voice_tone_wav(&ws.join(v_god_rel), 1.2, 165.0);

    let bgm_ref = FileRef::from_file(ws.join(bgm_rel), bgm_rel).expect("hash bgm");
    let narr_ref = FileRef::from_file(ws.join(v_narr_rel), v_narr_rel).expect("hash narr");
    let god_ref = FileRef::from_file(ws.join(v_god_rel), v_god_rel).expect("hash god");

    let shots = vec![
        Shot {
            id: "sh_01".to_string(),
            title: "Shot 1".to_string(),
            direction: "Opening".to_string(),
            duration_frames: shot_frames,
            quality_tier: QualityTier::Standard,
            sheet_ids: Vec::new(),
            lines: vec![ShotLineRef {
                line_id: "ln_narr".to_string(),
                offset_frames: 6,
            }],
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            selected_take_id: None,
            approved_take_id: None,
            blocking: None,
            act_label: Some("Act 1".to_string()),
            part_label: None,
        },
        Shot {
            id: "sh_02".to_string(),
            title: "Shot 2 God".to_string(),
            direction: "God speaks".to_string(),
            duration_frames: shot_frames,
            quality_tier: QualityTier::Standard,
            sheet_ids: Vec::new(),
            lines: vec![ShotLineRef {
                line_id: "ln_god".to_string(),
                offset_frames: 12,
            }],
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            selected_take_id: None,
            approved_take_id: None,
            blocking: None,
            act_label: Some("Act 1".to_string()),
            part_label: None,
        },
        Shot {
            id: "sh_03".to_string(),
            title: "Shot 3 After".to_string(),
            direction: "Aftermath".to_string(),
            duration_frames: shot_frames,
            quality_tier: QualityTier::Standard,
            sheet_ids: Vec::new(),
            lines: Vec::new(),
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            selected_take_id: None,
            approved_take_id: None,
            blocking: None,
            act_label: Some("Act 1".to_string()),
            part_label: None,
        },
    ];

    let lines = vec![
        Line {
            id: "ln_narr".to_string(),
            speaker: "Narrator".to_string(),
            text: "In the beginning".to_string(),
            tts_text: None,
            voice_id: "narr_01".to_string(),
            audio: Some(narr_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
        Line {
            id: "ln_god".to_string(),
            speaker: "하나님".to_string(),
            text: "빛이 있으라".to_string(),
            tts_text: None,
            voice_id: "god_01".to_string(),
            audio: Some(god_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
    ];

    let proj = ProjectV4 {
        schema: vcue_model::SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r51".to_string(),
            title: "R51 Audio Parity".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".into(), "sh_02".into(), "sh_03".into()],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            bgm_regions: vec![BgmRegion {
                id: "piece_01".to_string(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: "sh_01".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: shot_frames,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -10.0,
                fade_in_ms: 400,
                fade_out_ms: 400,
            }],
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-28.0),
                under_talk_db: -10.0,
                god_fade_down_ms: 300,
                god_fade_up_ms: 300,
                min_gap_to_raise_ms: 1000,
                quiet_lift_max_db: 0.0,
            }),
            bgm_dips: Vec::new(),
            script: Vec::new(),
        },
        sheets: Vec::new(),
        lines,
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    proj.validate().expect("valid project");
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save ws");
    proj
}

fn slice_max_abs_diff(a: &WavAudio, a_start_f: usize, b: &WavAudio, b_start_f: usize, frames: usize) -> f32 {
    assert_eq!(a.sample_rate, b.sample_rate);
    assert_eq!(a.channels, b.channels);
    let ch = a.channels as usize;
    let mut max_diff = 0.0f32;
    for f in 0..frames {
        for c in 0..ch {
            let va = a.samples[(a_start_f + f) * ch + c];
            let vb = b.samples[(b_start_f + f) * ch + c];
            max_diff = max_diff.max((va - vb).abs());
        }
    }
    max_diff
}

fn slice_rms(w: &WavAudio, start_f: usize, frames: usize) -> f32 {
    let ch = w.channels as usize;
    let mut sum_sq = 0.0f64;
    let count = frames * ch;
    for f in 0..frames {
        for c in 0..ch {
            let v = w.samples[(start_f + f) * ch + c] as f64;
            sum_sq += v * v;
        }
    }
    (sum_sq / (count.max(1) as f64)).sqrt() as f32
}

#[test]
fn r51_watch_continuous_mix_and_single_shot_preview_match_export_across_all_transitions() {
    let _g = serial_guard();
    let cfg = temp_dir("cfg_parity");
    let ws = temp_dir("ws_parity");
    let _env = FakePwCatEnv::install(&cfg);

    // 3 shots x 72f (3.0s each) = 9.0s total chapter, 1 BGM region spanning all 3 shots.
    let proj = build_three_shot_bgm_god_workspace(&ws, 72, 10.0);
    let out_mp4 = ws.join("exports").join("r51_draft.mp4");
    let exp = export_v4_chapter_with_mode(&ws, &proj, &out_mp4, ExportMode::DraftPreview, None)
        .expect("export draft");
    let exp_wav = read_wav_file(&exp.master_wav).expect("read export_master.wav");

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(s.active_tab, WorkbenchTab::Main);
    assert_eq!(s.review.review_loop_mode, ReviewLoopMode::Chapter);

    // 1. Start Watch playback from Shot 1 -> loads full chapter mix WAV matching export_master.wav bit-for-bit!
    s.apply_action(Action::TogglePlay);
    assert!(s.playing);
    assert!(s.v0.chapter_audio_loaded, "Watch Chapter mode must load full chapter mix");
    let watch_wav_path = s
        .audio_player
        .loaded_wav_path()
        .expect("chapter mix wav loaded")
        .to_path_buf();
    assert!(
        watch_wav_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("chapter_bgm_preview_mix_")),
        "expected keyed chapter mix wav, got {}",
        watch_wav_path.display()
    );
    let watch_wav = read_wav_file(&watch_wav_path).expect("read watch chapter mix");
    assert_eq!(watch_wav.frame_count(), exp_wav.frame_count());
    let full_diff = slice_max_abs_diff(&watch_wav, 0, &exp_wav, 0, exp_wav.frame_count());
    assert!(
        full_diff <= 1e-4,
        "Watch continuous chapter mix must match export_master.wav sample-for-sample! max_diff={full_diff}"
    );

    // 2. Cross Shot 1 -> Shot 2 boundary: loaded WAV path & chapter_audio_loaded MUST stay intact (no restart)!
    s.audio_player.seek_frame(70);
    s.sync_clock.seek_frame(70);
    s.selected_shot = 0;
    s.playhead_frame = 70;
    for _ in 0..8 {
        s.tick_playback(45.0);
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        s.audio_player.loaded_wav_path(),
        Some(watch_wav_path.as_path()),
        "crossing shot boundary must NOT reload or replace chapter mix WAV"
    );
    assert!(s.v0.chapter_audio_loaded);
    assert!(s.audio_player.state().is_playing);

    // 3. Start from middle shot (Shot 2, global frame 72): audio clock starts near global frame 72 (NOT 0)!
    s.apply_action(Action::SelectShot(1));
    assert!(!s.playing);
    s.apply_action(Action::TogglePlay);
    assert!(s.v0.chapter_audio_loaded);
    let mid_clk = s.audio_player.audio_clock_frame().expect("mid clock");
    assert!(
        mid_clk >= 70 && mid_clk <= 85,
        "starting playback on Shot 2 must start chapter audio at global frame ~72, got {mid_clk}"
    );

    // 4. Scrub to global frame 150 (Shot 3) -> TogglePlay starts chapter audio at ~150!
    s.apply_action(Action::ScrubGlobalFrame(150));
    assert!(!s.playing);
    s.apply_action(Action::TogglePlay);
    let scrub_clk = s.audio_player.audio_clock_frame().expect("scrub clock");
    assert!(
        scrub_clk >= 148 && scrub_clk <= 165,
        "playback after ScrubGlobalFrame(150) must play from global frame ~150, got {scrub_clk}"
    );

    // 5. Switch to 1/2x (pauses audio), advance, then restore 1x -> resumes at current global frame!
    s.apply_action(Action::SetReviewSpeed(1)); // 1/2x
    assert!(!s.audio_player.state().is_playing, "1/2x must pause audio");
    s.apply_action(Action::SetReviewSpeed(0)); // back to 1x
    assert!(
        s.audio_player.state().is_playing && s.v0.chapter_audio_loaded,
        "1/2x -> 1x restore must resume chapter audio"
    );
    let speed_clk = s.audio_player.audio_clock_frame().expect("speed clock");
    assert!(
        speed_clk >= 148,
        "1/2x -> 1x must resume at current global frame (~150), not local frame! got {speed_clk}"
    );

    // 6. Start while muted on Shot 2 -> unmute mid-playback -> chapter audio starts at current global frame!
    s.apply_action(Action::TogglePlay); // pause
    s.apply_action(Action::SelectShot(1));
    s.apply_action(Action::ToggleAudioOutput); // mute
    assert!(s.audio_muted);
    s.apply_action(Action::TogglePlay);
    assert!(!s.audio_player.state().is_playing);
    s.apply_action(Action::ToggleAudioOutput); // unmute while playing!
    assert!(!s.audio_muted);
    assert!(
        s.audio_player.state().is_playing && s.v0.chapter_audio_loaded,
        "unmuting during Watch playback must start chapter audio immediately"
    );
    let unmute_clk = s.audio_player.audio_clock_frame().expect("unmute clock");
    assert!(
        unmute_clk >= 70 && unmute_clk <= 95,
        "unmuting on Shot 2 must play from global frame ~72, got {unmute_clk}"
    );

    // 7. Edit right before playback (AdjustShotDuration +24f) -> next TogglePlay remixes to a new keyed WAV!
    s.apply_action(Action::TogglePlay); // pause
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::AdjustShotDuration(24));
    s.apply_action(Action::TogglePlay);
    let edited_wav_path = s
        .audio_player
        .loaded_wav_path()
        .expect("edited chapter wav")
        .to_path_buf();
    assert_ne!(
        edited_wav_path, watch_wav_path,
        "editing timeline right before playback must remix to a new keyed chapter WAV"
    );
    s.apply_action(Action::TogglePlay); // pause
    s.apply_action(Action::Undo); // restore original 72f/72f/72f timing for per-shot slice parity!

    // 8. Per-shot preview (`shot_sh_02_mix.wav` on Video tab):
    //    MUST advance `source_in_ms` by 3000ms, apply God-speech ducking, and NOT re-apply region fade-in/out!
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(1)); // sh_02: global [3.0s..6.0s], God voice at +0.5s..+1.7s
    s.apply_action(Action::TogglePlay);
    assert!(!s.v0.chapter_audio_loaded, "Video tab shot playback must use per-shot WAV");
    let shot2_wav_path = s
        .audio_player
        .loaded_wav_path()
        .expect("shot2 wav")
        .to_path_buf();
    assert!(
        shot2_wav_path.to_string_lossy().contains("shot_sh_02_mix.wav"),
        "expected shot_sh_02_mix.wav, got {}",
        shot2_wav_path.display()
    );
    let shot2_wav = read_wav_file(&shot2_wav_path).expect("read shot_sh_02_mix.wav");
    // Compare Shot 2 slice [3.0s..6.0s] (frames 144_000..288_000) of export_master.wav against shot_sh_02_mix.wav!
    // Check steady BGM head [0.05s..0.20s] (no spurious fade-in!) and tail [2.5s..2.95s] (no spurious fade-out!)
    // AND exact waveform match (proving source_in_ms was shifted by 3000ms + God ducking applied!).
    let exp_shot2_start = 3 * 48_000;
    let head_diff = slice_max_abs_diff(&shot2_wav, 2400, &exp_wav, exp_shot2_start + 2400, 7200);
    let god_diff = slice_max_abs_diff(&shot2_wav, 36_000, &exp_wav, exp_shot2_start + 36_000, 24_000);
    let tail_diff = slice_max_abs_diff(&shot2_wav, 120_000, &exp_wav, exp_shot2_start + 120_000, 20_000);
    assert!(
        head_diff <= 2e-3 && god_diff <= 2e-3 && tail_diff <= 2e-3,
        "shot_sh_02_mix.wav must match exported Shot 2 slice (source_in_ms offset, God ducking, no spurious fades): head={head_diff}, god={god_diff}, tail={tail_diff}"
    );
    // Also verify Shot 3 (`sh_03`, pure BGM, global [6.0s..9.0s]) matches exported Shot 3 slice AND does NOT match Shot 1 [0s..3s]!
    s.apply_action(Action::SelectShot(2));
    s.apply_action(Action::TogglePlay);
    let shot3_wav_path = s.audio_player.loaded_wav_path().expect("shot3 wav").to_path_buf();
    let shot3_wav = read_wav_file(&shot3_wav_path).expect("read shot3");
    let shot3_vs_exp3 = slice_max_abs_diff(&shot3_wav, 4800, &exp_wav, 6 * 48_000 + 4800, 24_000);
    let shot3_vs_exp1 = slice_max_abs_diff(&shot3_wav, 4800, &exp_wav, 4800, 24_000);
    assert!(
        shot3_vs_exp3 <= 2e-3 && shot3_vs_exp1 > 0.05,
        "shot_sh_03_mix.wav must play 6s..9s of BGM (not 0s..3s): vs_exp3={shot3_vs_exp3}, vs_exp1={shot3_vs_exp1}"
    );

    // 9. Verify `shot_sh_02_mix.wav` cache invalidates when BGM region offset or God speaker changes!
    s.apply_action(Action::TogglePlay); // pause
    s.apply_action(Action::SelectShot(1));
    s.apply_action(Action::TogglePlay); // prime cache for sh_02 with God speaker
    let rms_god_muted = slice_rms(&read_wav_file(&shot2_wav_path).expect("read"), 40_000, 12_000);
    s.apply_action(Action::TogglePlay); // pause
    // Mutate God speaker -> Narrator (removes -28 dB God ducking!) WITHOUT touching project_mutation_gen directly:
    s.project.lines[1].speaker = "Narrator".to_string();
    s.project.chapter.bgm_regions[0].source_in_ms = 1200;
    s.apply_action(Action::TogglePlay);
    let shot2_updated = read_wav_file(&shot2_wav_path).expect("read updated shot2");
    let diff_after_change = slice_max_abs_diff(&shot2_updated, 40_000, &shot2_wav, 40_000, 12_000);
    assert!(
        diff_after_change > 0.02,
        "shot_sh_02_mix.wav cache MUST regenerate when BGM region or God speaker changes! diff={diff_after_change}, rms_god={rms_god_muted}"
    );

    drop(s);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r51_long_watch_mix_is_async_off_ui_thread_and_cleans_only_dead_pid_temps() {
    let _g = serial_guard();
    let cfg = temp_dir("cfg_async");
    let ws = temp_dir("ws_async");
    let _env = FakePwCatEnv::install(&cfg);

    // 3 shots x 360f (15s each) = 45s total (> 30s threshold -> async ChapterMixWorker on Watch TogglePlay!).
    let _proj = build_three_shot_bgm_god_workspace(&ws, 360, 46.0);

    // P3: Seed one dead-PID temp file and one live-PID temp file in `work/preview_audio/`.
    let preview_dir = ws.join("work").join("preview_audio");
    fs::create_dir_all(&preview_dir).expect("mkdir preview");
    let mut child = Command::new("/bin/true").spawn().expect("spawn true");
    let dead_pid_reaped = child.id();
    let _ = child.wait();
    let dead_tmp = preview_dir.join(format!(
        ".chapter_bgm_preview_mix_dead00001234.wav.tmp.{dead_pid_reaped}.1"
    ));
    let live_tmp = preview_dir.join(format!(
        ".chapter_bgm_preview_mix_live00001234.wav.tmp.{}.99",
        std::process::id()
    ));
    fs::write(&dead_tmp, b"orphaned").expect("write dead tmp");
    fs::write(&live_tmp, b"in-flight").expect("write live tmp");

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert_eq!(s.active_tab, WorkbenchTab::Main);

    // Pressing Play on 45s Watch chapter must play sound IMMEDIATELY (< 1s) via current-shot
    // fallback while ChapterMixWorker builds the 45s chapter mix off the UI thread!
    let t0 = Instant::now();
    s.apply_action(Action::TogglePlay);
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "Watch TogglePlay on 45s chapter stalled UI thread for {:?}",
        t0.elapsed()
    );
    assert!(s.playing, "visual playback must start immediately while mixing");
    assert!(
        s.audio_player.state().is_playing,
        "sound must start immediately via shot fallback instead of 5-8s silence!"
    );
    assert!(
        s.is_chapter_mix_busy(),
        "ChapterMixWorker should be mixing full 45s chapter in background"
    );
    assert!(
        s.status_line.contains("준비") || s.status_line.contains("Preparing"),
        "status_line must indicate background chapter audio mixing, got: {}",
        s.status_line
    );

    // Visual frames keep advancing smoothly while background mix runs, then chapter audio attaches automatically!
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        s.tick_playback(42.0);
        if s.v0.chapter_audio_loaded && s.audio_player.state().is_playing {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        s.v0.chapter_audio_loaded && s.audio_player.state().is_playing,
        "Watch chapter audio must attach and start playing automatically once ChapterMixDone arrives"
    );
    let orig_chap_wav = s
        .audio_player
        .loaded_wav_path()
        .expect("chapter wav")
        .to_path_buf();

    // P3 verification: dead-PID temp removed, live-PID temp strictly preserved!
    assert!(
        !dead_tmp.exists(),
        "orphaned .tmp file from dead PID {dead_pid_reaped} must be cleaned up"
    );
    assert!(
        live_tmp.exists(),
        "live-PID .tmp file belonging to active process must NEVER be deleted"
    );

    // Dialogue-text-only external save during playback MUST keep live chapter audio uninterrupted!
    let mut ext = ProjectV4::load(ws.join(vcue_model::PROJECT_V4_FILENAME)).expect("load ext");
    ext.lines[0].text = "Updated dialogue text only (audio unchanged)".to_string();
    ext.save_atomic(ws.join(vcue_model::PROJECT_V4_FILENAME))
        .expect("save ext");
    assert!(s.poll_external_disk_changes());
    assert!(
        s.playing && s.v0.chapter_audio_loaded && s.audio_player.state().is_playing,
        "dialogue-text-only external save must NOT cut or interrupt live Watch chapter audio"
    );
    assert!(
        !s.is_chapter_mix_busy(),
        "dialogue-text-only external save must NOT trigger a chapter remix"
    );
    assert_eq!(s.audio_player.loaded_wav_path(), Some(orig_chap_wav.as_path()));

    // Live edit DURING playback (`AdjustShotDuration(24)`) MUST detect key mismatch on next tick
    // and switch to a NEW keyed chapter mix WAV instead of playing the stale mix across shot boundaries!
    s.apply_action(Action::AdjustShotDuration(24));
    let deadline_edit = Instant::now() + Duration::from_secs(15);
    let mut switched_wav = None;
    while Instant::now() < deadline_edit {
        s.tick_playback(42.0);
        if s.v0.chapter_audio_loaded {
            if let Some(p) = s.audio_player.loaded_wav_path() {
                if p != orig_chap_wav.as_path() {
                    switched_wav = Some(p.to_path_buf());
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    let edited_chap_wav = switched_wav
        .expect("live AdjustShotDuration during Watch playback must remix and switch to new keyed chapter WAV");
    assert!(edited_chap_wav.is_file());
    drop(s);

    // Closing and reopening VCUE on the unchanged >30s workspace MUST reuse the on-disk keyed
    // chapter mix WAV immediately (`0.0s`, zero remixing)!
    let mut s2 = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    let t_reopen = Instant::now();
    s2.apply_action(Action::TogglePlay);
    assert!(
        t_reopen.elapsed() < Duration::from_millis(400),
        "reopened workspace must reuse on-disk chapter mix immediately, took {:?}",
        t_reopen.elapsed()
    );
    assert!(
        s2.v0.chapter_audio_loaded && s2.audio_player.state().is_playing,
        "reopened Watch playback must load cached on-disk chapter mix immediately"
    );
    assert!(
        !s2.is_chapter_mix_busy(),
        "reopened unchanged workspace must NOT trigger background remix"
    );
    assert_eq!(
        s2.audio_player.loaded_wav_path(),
        Some(edited_chap_wav.as_path())
    );

    drop(s2);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r51_standalone_shot_preview_matches_prior_shot_ducking_recovery_and_overlapping_bgm() {
    let _g = serial_guard();
    let cfg = temp_dir("cfg_recovery");
    let ws = temp_dir("ws_recovery");
    let _env = FakePwCatEnv::install(&cfg);

    // Shot 2 (3s..6s) has God speech at +1.4s..+2.6s (global 4.4s..5.6s) with 2000ms recovery
    // tail extending through 5.6s..7.6s (1.6s into Shot 3!), PLUS a second overlapping BGM region
    // starting in Shot 2 (+2.0s) and overlapping Region 1 through Shot 3 (+1.5s)!
    let mut proj = build_three_shot_bgm_god_workspace(&ws, 72, 12.0);
    // Move God line near the end of Shot 2 so recovery tail spans across Shot 2 -> Shot 3 boundary:
    proj.shots[1].lines[0].offset_frames = 34; // 34f / 24 = 1.42s (+1.2s voice -> ends 2.62s, 0.38s before Shot 3!)
    proj.chapter.bgm_mix = Some(BgmMixConfig {
        under_god_db: Some(-28.0),
        under_talk_db: -10.0,
        god_fade_down_ms: 300,
        god_fade_up_ms: 2000,
        min_gap_to_raise_ms: 1000,
        quiet_lift_max_db: 0.0,
    });
    // Add a second overlapping BGM region starting in Shot 2 and ending at end of Shot 3,
    // while Region 1 ends midway through Shot 3 (equal-power crossfade inside Shot 3!).
    let bgm2_rel = "audio/bgm/chirp_overlap.wav";
    write_chirp_bgm_wav(&ws.join(bgm2_rel), 10.0);
    let bgm2_ref = FileRef::from_file(ws.join(bgm2_rel), bgm2_rel).expect("hash bgm2");
    proj.chapter.bgm_regions[0].end = ShotAnchor {
        shot_id: "sh_03".to_string(),
        offset_frames: 48,
    };
    proj.chapter.bgm_regions.push(BgmRegion {
        id: "piece_02".to_string(),
        audio: bgm2_ref,
        start: ShotAnchor {
            shot_id: "sh_02".to_string(),
            offset_frames: 48,
        },
        end: ShotAnchor {
            shot_id: "sh_03".to_string(),
            offset_frames: 72,
        },
        source_in_ms: 500,
        source_out_ms: None,
        candidate_id: None,
        gain_db: -6.0,
        duck_db: -10.0,
        fade_in_ms: 300,
        fade_out_ms: 300,
    });
    proj.validate().expect("valid");
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save");

    let out_mp4 = ws.join("exports").join("r51_recovery.mp4");
    let exp = export_v4_chapter_with_mode(&ws, &proj, &out_mp4, ExportMode::DraftPreview, None)
        .expect("export");
    let exp_wav = read_wav_file(&exp.master_wav).expect("read export");

    // Delete any preview_audio so Shot 3 MUST use the standalone padded-window path (NO chapter mix on disk!).
    let _ = fs::remove_dir_all(ws.join("work").join("preview_audio"));

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(2)); // sh_03: global 6.0s..9.0s
    s.apply_action(Action::TogglePlay);
    let shot3_path = s
        .audio_player
        .loaded_wav_path()
        .expect("shot3 wav")
        .to_path_buf();
    assert!(shot3_path.to_string_lossy().contains("shot_sh_03_mix.wav"));
    let shot3_wav = read_wav_file(&shot3_path).expect("read shot3");

    // Check 0.5-second RMS parity across ALL 6 half-second windows of Shot 3 (including the first
    // 1.6s God-speech recovery tail AND the overlapping BGM equal-power crossfade!): every bin < 0.5 dB!
    let exp_s3_base = 6 * 48_000;
    for bin in 0..6usize {
        let off = bin * 24_000;
        let rms_shot = slice_rms(&shot3_wav, off, 24_000).max(1e-6);
        let rms_exp = slice_rms(&exp_wav, exp_s3_base + off, 24_000).max(1e-6);
        let db_diff = (20.0 * (rms_shot / rms_exp).log10()).abs();
        assert!(
            db_diff < 0.5,
            "Shot 3 bin {bin} (0.5s window) differed from export by {db_diff:.2} dB (shot_rms={rms_shot:.5}, exp_rms={rms_exp:.5})!"
        );
    }

    drop(s);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
