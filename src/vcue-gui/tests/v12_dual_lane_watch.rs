//! V12 Wave 2 Native GUI verification:
//! 1. Dual-lane `-56..-10 dB` Voice & Music waveform lanes with `under_god_db = -12.0`
//!    and explicit `-19 dB` BGM dip band (`dip_windows`), clickable per-track controls
//!    (`ToggleVoiceTrackMute`, `ToggleMusicTrackMute`, `AdjustVoiceTrackGainDb`,
//!    `AdjustMusicTrackGainDb`) + clamping (`-24..=12 dB`).
//! 2. Chapter audio mix preview respects track mutes and gain dB via
//!    `build_chapter_audio_mix_with_gains` (muting Voice zeroes voice energy; muting Music
//!    zeroes BGM energy; unmuting restores both).
//! 3. Offscreen EN (`1280x720`) & KO (`1366x840`) PNG renders of dual-lane `0. Watch`
//!    strictly `<= 100 MiB` RSS.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use vcue_audio::wav::{read_wav_file, write_wav_file, WavAudio, WavFormat};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_model::{
    BgmCandidate, BgmDip, BgmMixConfig, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4,
    ProjectV4, QualityTier, ScriptEntry, Shot, ShotAnchor, ShotLineRef, SCHEMA_PROJECT_V4,
};
use vcue_splice::read_process_rss_kib;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vcue_v12_gui_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_tone_wav(path: &Path, freq_hz: f32, dur_sec: f32, amp: f32, rel: &str) -> FileRef {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * dur_sec).round() as usize;
    let mut samples = Vec::with_capacity(total);
    for i in 0..total {
        let t = (i as f32) / (sr as f32);
        samples.push((std::f32::consts::TAU * freq_hz * t).sin() * amp);
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
    FileRef::from_file(path, rel).expect("hash wav")
}

fn verify_png(path: &Path, w: u32, h: u32) {
    let f = fs::File::open(path).expect("open png");
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info().expect("read png info");
    assert_eq!(reader.info().width, w);
    assert_eq!(reader.info().height, h);
}

fn build_v12_dual_lane_workspace(dir: &Path) {
    let voice_1 = write_tone_wav(&dir.join("audio/v1.wav"), 320.0, 2.0, 0.45, "audio/v1.wav");
    let voice_god =
        write_tone_wav(&dir.join("audio/v_god.wav"), 150.0, 2.0, 0.50, "audio/v_god.wav");
    let bgm_a = write_tone_wav(&dir.join("audio/bgm_a.wav"), 220.0, 12.0, 0.40, "audio/bgm_a.wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v12_dual".to_string(),
            title: "V12 Dual-Lane dB Watch".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![
                "sh_01".to_string(),
                "sh_02".to_string(),
                "sh_03".to_string(),
            ],
            bgm_candidates: vec![BgmCandidate {
                id: "cand_a".to_string(),
                label: "A Daegeum".to_string(),
                audio: bgm_a.clone(),
                seed: 101,
                prompt: "calm flute".to_string(),
                structure: "A-B".to_string(),
                duration_sec: 12,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("cand_a".to_string()),
            bgm_regions: vec![BgmRegion {
                id: "reg_a".to_string(),
                audio: bgm_a,
                start: ShotAnchor {
                    shot_id: "sh_01".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 96,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: Some("cand_a".to_string()),
                gain_db: 0.0,
                duck_db: -9.0,
                fade_in_ms: 100,
                fade_out_ms: 100,
            }],
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_01".to_string()),
                    text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("2".to_string()),
                    speaker: "God".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_02".to_string()),
                    text: "생육하고 번성하여 땅에 충만하라".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_3".to_string(),
                    verse: Some("20".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("sh_03".to_string()),
                    text: "고요한 포도원 언덕의 바람".to_string(),
                    part_label: Some("2부".to_string()),
                    act_label: Some("2부 2막: 고요".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-12.0),
                ..BgmMixConfig::default()
            }),
            bgm_dips: vec![BgmDip {
                id: "dip_hush".to_string(),
                start: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 12,
                },
                end: ShotAnchor {
                    shot_id: "sh_03".to_string(),
                    offset_frames: 72,
                },
                db: -19.0,
                fade_down_ms: 600,
                fade_up_ms: 800,
                reason: Some("Hushed dramatic beat".to_string()),
            }],
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "ln_01".to_string(),
                speaker: "Narrator".to_string(),
                text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
                tts_text: None,
                voice_id: "narrator".to_string(),
                audio: Some(voice_1),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_02".to_string(),
                speaker: "God".to_string(),
                text: "생육하고 번성하여 땅에 충만하라".to_string(),
                tts_text: None,
                voice_id: "god".to_string(),
                audio: Some(voice_god),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "sh_01".to_string(),
                title: "Opening Altar".to_string(),
                direction: "Wide shot of valley stone altar at dawn".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "ln_01".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 1막: 복과 명령".to_string()),
            },
            Shot {
                id: "sh_02".to_string(),
                title: "God Speaks".to_string(),
                direction: "Skyward gaze under smooth -12 dB ducking".to_string(),
                duration_frames: 72,
                lines: vec![ShotLineRef {
                    line_id: "ln_02".to_string(),
                    offset_frames: 0,
                }],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 1막: 복과 명령".to_string()),
            },
            Shot {
                id: "sh_03".to_string(),
                title: "Hushed Dip".to_string(),
                direction: "Wind across hillside with -19 dB music dip".to_string(),
                duration_frames: 96,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("2부".to_string()),
                act_label: Some("2부 2막: 고요".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    save_v4_workspace_pair(dir, &proj, &ProjectHistoryV4::new()).expect("save v12 workspace");
}

#[test]
fn v12_dual_lane_track_controls_actions_mix_gains_and_en_ko_renders_under_100mb() {
    let _guard = serial_guard();
    let dir = temp_dir("dual_lane");
    build_v12_dual_lane_workspace(&dir);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    assert!(state.project_loaded);
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // Waveform exposes dual-lane dB peaks, God -12 dB ducking, and -19 dB dip window
    let wf = &state.v0.waveform;
    assert_eq!(wf.god_duck_db, Some(-12.0));
    assert_eq!(wf.dip_windows.len(), 1);
    assert!((wf.dip_windows[0].2 - (-19.0)).abs() < 0.01);
    assert!(wf.voice_peaks_db.iter().any(|&p| p > 0.2));
    assert!(wf.music_peaks_db.iter().any(|&p| p > 0.2));

    // Render into Controls and verify all 6 clickable track-control hits exist!
    let mut controls = Controls::default();
    let mut fs = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1366, 840);

    for expected in [
        Action::ToggleVoiceTrackMute,
        Action::ToggleMusicTrackMute,
        Action::AdjustVoiceTrackGainDb(-3),
        Action::AdjustVoiceTrackGainDb(3),
        Action::AdjustMusicTrackGainDb(-3),
        Action::AdjustMusicTrackGainDb(3),
    ] {
        let hit = controls
            .hits
            .iter()
            .find(|h| h.action == expected)
            .unwrap_or_else(|| panic!("missing hit target for {expected:?}"))
            .clone();
        let cx = (hit.rect[0] + hit.rect[2]) * 0.5;
        let cy = (hit.rect[1] + hit.rect[3]) * 0.5;
        assert_eq!(controls.hit_at(cx, cy), Some(expected));
    }
    assert!(
        controls.scrub_zones.iter().any(|z| z.is_global),
        "global scrub zone must cover the dual-lane waveform canvas"
    );

    // Exercise mute & gain actions + clamping (-24..=12 dB)
    assert!(!state.v0.voice_muted);
    assert!(!state.v0.music_muted);
    assert_eq!(state.v0.voice_gain_db, 0);
    assert_eq!(state.v0.music_gain_db, 0);

    state.apply_action(Action::ToggleVoiceTrackMute);
    assert!(state.v0.voice_muted);
    state.apply_action(Action::ToggleMusicTrackMute);
    assert!(state.v0.music_muted);

    // Play chapter audio with BOTH muted -> generated preview mix WAV must be silent (0.0)
    state.apply_action(Action::PlayChapterAudioAt(0.1));
    let mix_path = state
        .bgm_ui
        .chapter_mix_path
        .clone()
        .expect("chapter mix wav built");
    let silent_wav = read_wav_file(&mix_path).expect("read muted mix wav");
    let max_muted = silent_wav
        .samples
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_muted < 1e-4,
        "expected silent mix when both voice & music muted, got max={max_muted}"
    );

    // Unmute music while playing -> immediately rebuilds audible chapter mix WAV
    state.apply_action(Action::ToggleMusicTrackMute);
    assert!(!state.v0.music_muted);
    let mix_path2 = state
        .bgm_ui
        .chapter_mix_path
        .clone()
        .expect("rebuilt chapter mix wav");
    let music_only_wav = read_wav_file(&mix_path2).expect("read music-only mix wav");
    let max_music = music_only_wav
        .samples
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_music > 0.05,
        "expected audible music after unmuting music track, got max={max_music}"
    );

    // Unmute voice and test gain clamping (-24..=12)
    state.apply_action(Action::ToggleVoiceTrackMute);
    assert!(!state.v0.voice_muted);
    state.apply_action(Action::AdjustVoiceTrackGainDb(3));
    assert_eq!(state.v0.voice_gain_db, 3);
    state.apply_action(Action::AdjustVoiceTrackGainDb(50));
    assert_eq!(state.v0.voice_gain_db, 12);
    state.apply_action(Action::AdjustVoiceTrackGainDb(-100));
    assert_eq!(state.v0.voice_gain_db, -24);

    state.apply_action(Action::AdjustMusicTrackGainDb(-3));
    assert_eq!(state.v0.music_gain_db, -3);
    state.apply_action(Action::AdjustMusicTrackGainDb(-50));
    assert_eq!(state.v0.music_gain_db, -24);
    state.apply_action(Action::AdjustMusicTrackGainDb(100));
    assert_eq!(state.v0.music_gain_db, 12);

    // Reset to realistic preview state and render KO (1366x840) & EN (1280x720) PNGs <= 100 MiB RSS
    state.v0.voice_gain_db = 0;
    state.v0.music_gain_db = -3;
    let ko_png = dir.join("v12_dual_ko.png");
    let ko_rep = render_frame_to_png(&mut state, 1366, 840, &ko_png).expect("render KO PNG");
    assert!(
        ko_rep.rss_mib <= 100.0,
        "V12 KO RSS {:.2} MiB exceeded 100 MiB",
        ko_rep.rss_mib
    );
    verify_png(&ko_png, 1366, 840);

    let mut en_state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("en"));
    en_state.use_null_audio_backend();
    en_state.apply_action(Action::ToggleMusicTrackMute);
    let en_png = dir.join("v12_dual_en.png");
    let en_rep = render_frame_to_png(&mut en_state, 1280, 720, &en_png).expect("render EN PNG");
    assert!(
        en_rep.rss_mib <= 100.0,
        "V12 EN RSS {:.2} MiB exceeded 100 MiB",
        en_rep.rss_mib
    );
    verify_png(&en_png, 1280, 720);

    let rss_kib = read_process_rss_kib();
    assert!(
        rss_kib <= 100 * 1024,
        "V12 process RSS {} MiB exceeded 100 MiB cap",
        rss_kib / 1024
    );

    let _ = fs::remove_dir_all(&dir);
}
