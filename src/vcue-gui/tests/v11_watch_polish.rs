//! V11 Wave 2 Native GUI polish verification:
//! 1. `1부` / `2부` Part banners above Act headers in Bible script + Part divider ticks
//!    (`wf.part_borders`) on the full-chapter waveform + top-left Part | Act badge,
//!    rendering cleanly on `0. Watch` strictly `<= 100 MiB` RSS.
//! 2. Internal bracket tags like `[silent_person_20step] |` and `| must_review: ...` are
//!    stripped in displayed shot direction (`clean_user_facing_direction`).
//! 3. Fast `< 2.0s` startup on large (`> 16 MiB`) media-filled workspaces: defers heavy
//!    voice/prefilter caches, full-disk 220 MiB SHA-256 pass, and preview audio WAV mix
//!    until entering Sound/Export or pressing Play!

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{clean_user_facing_direction, save_v4_workspace_pair};
use vcue_gui::{render_frame_to_png, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{
    BgmCandidate, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry,
    Shot, ShotLineRef, Take, TakeOrigin, SCHEMA_PROJECT_V4,
};
use vcue_splice::read_process_rss_kib;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vcue_v11_gui_{tag}_{}_{n}", std::process::id()));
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

fn build_two_part_workspace(dir: &Path) {
    let voice_1 = write_tone_wav(&dir.join("audio/v1.wav"), 220.0, 1.5, 0.40, "audio/v1.wav");
    let bgm_1 = write_tone_wav(&dir.join("audio/bgm1.wav"), 165.0, 3.0, 0.35, "audio/bgm1.wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v11_parts".to_string(),
            title: "V11 Part Hierarchy Chapter".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![
                "gen09.a1.01".to_string(),
                "gen09.a1.02".to_string(),
                "gen09.a3.01".to_string(),
            ],
            bgm_regions: Vec::new(),
            bgm_candidates: vec![BgmCandidate {
                id: "bgm_cand_0001".to_string(),
                label: "Opening Strings".to_string(),
                audio: bgm_1,
                seed: 42,
                prompt: "Calm orchestral strings".to_string(),
                structure: "intro-outro".to_string(),
                duration_sec: 3,
                recipe: None,
            }],
            selected_bgm_candidate_id: Some("bgm_cand_0001".to_string()),
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a1.01".to_string()),
                    text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 1막: 복과 명령".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("12".to_string()),
                    speaker: "God".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a1.02".to_string()),
                    text: "내가 내 무지개를 구름 속에 두었나니".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 2막: 무지개 언약".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_3".to_string(),
                    verse: Some("20".to_string()),
                    speaker: "Narrator".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a3.01".to_string()),
                    text: "노아가 농사를 시작하여 포도나무를 심었더니".to_string(),
                    part_label: Some("2부".to_string()),
                    act_label: Some("2부 3막: 포도원".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![Line {
            id: "ln_01".to_string(),
            speaker: "Narrator".to_string(),
            text: "하나님이 노아와 그 아들들에게 복을 주시며".to_string(),
            tts_text: None,
            voice_id: "narrator".to_string(),
            audio: Some(voice_1),
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots: vec![
            Shot {
                id: "gen09.a1.01".to_string(),
                title: "노아의 축복".to_string(),
                direction: "[silent_person_20step] | 아침 빛이 평원에 비춘다 | must_review: hand"
                    .to_string(),
                duration_frames: 48,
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
                no_first_frame: false,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 1막: 복과 명령".to_string()),
            },
            Shot {
                id: "gen09.a1.02".to_string(),
                title: "무지개 언약".to_string(),
                direction: "[lipsync_12step] | 구름 사이 무지개".to_string(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 2막: 무지개 언약".to_string()),
            },
            Shot {
                id: "gen09.a3.01".to_string(),
                title: "포도원 시작".to_string(),
                direction: "언덕 위 포도나무를 심는 노아".to_string(),
                duration_frames: 72,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: Some("2부".to_string()),
                act_label: Some("2부 3막: 포도원".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };

    save_v4_workspace_pair(dir, &proj, &ProjectHistoryV4::new()).expect("save workspace");
}

#[test]
fn v11_watch_part_headers_part_borders_clean_direction_and_rss() {
    let _guard = serial_guard();
    let dir = temp_dir("parts_clean_dir");
    build_two_part_workspace(&dir);

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    assert!(state.project_loaded);
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // 1. Waveform part_borders populated for 1부 and 2부 at exact chapter fractions (0.0 & 96/168)
    let pb = &state.v0.waveform.part_borders;
    assert_eq!(pb.len(), 2, "expected 2 part_borders, got {pb:?}");
    assert_eq!(pb[0].1, "1부");
    assert_eq!(pb[1].1, "2부");
    assert!((pb[0].0 - 0.0).abs() < 0.01);
    assert!((pb[1].0 - (96.0 / 168.0)).abs() < 0.01);

    // 2. Internal tags stripped cleanly for displayed direction
    let shot0 = state.current_shot().expect("shot0");
    let cleaned = clean_user_facing_direction(&shot0.direction);
    assert_eq!(cleaned, "아침 빛이 평원에 비춘다");
    assert!(!cleaned.contains("silent_person_20step"));
    assert!(!cleaned.contains("must_review"));

    // 3. Render 0. Watch offscreen to PNG and confirm <= 100 MiB RSS
    let out_png = dir.join("v11_watch_ko.png");
    let rep = render_frame_to_png(&mut state, 1280, 760, &out_png).expect("render 0. Watch PNG");
    assert!(out_png.is_file(), "rendered PNG must exist");
    assert!(rep.rss_kib <= 100 * 1024, "0. Watch report RSS {} MiB exceeded 100 MiB", rep.rss_kib / 1024);

    let rss_kib = read_process_rss_kib();
    assert!(
        rss_kib <= 100 * 1024,
        "0. Watch RSS {} MiB exceeded 100 MiB cap",
        rss_kib / 1024
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v11_large_workspace_fast_startup_defers_heavy_caches_and_loads_lazily() {
    let _guard = serial_guard();
    let dir = temp_dir("large_fast_start");
    build_two_part_workspace(&dir);

    // Create a >16 MiB sparse dummy take file on disk (takes < 1 ms via set_len)
    let takes_dir = dir.join("media/takes");
    fs::create_dir_all(&takes_dir).expect("mkdir takes");
    let big_rel = "media/takes/big_take_18mb.mp4";
    let big_abs = dir.join(big_rel);
    let f = File::create(&big_abs).expect("create big take");
    f.set_len(18 * 1024 * 1024).expect("set_len 18 MiB");
    drop(f);

    let (mut proj, hist, _) =
        vcue_core::load_v4_workspace_recovering_history(&dir).expect("load ws");
    proj.takes.push(Take {
        id: "tk_big".to_string(),
        shot_id: "gen09.a1.01".to_string(),
        origin: TakeOrigin::Imported,
        video: FileRef {
            path: big_rel.to_string(),
            sha256: "0".repeat(64),
        },
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    });
    proj.shots[0].selected_take_id = Some("tk_big".to_string());
    save_v4_workspace_pair(&dir, &proj, &hist).expect("save big ws");

    let t0 = Instant::now();
    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("en"));
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "large workspace startup took {:.2}s (must be < 2.0s)",
        elapsed.as_secs_f64()
    );
    assert!(state.project_loaded);
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // Heavy voice/prefilter caches and shot preview WAV mix are deferred on 0. Watch startup
    assert!(
        state.line_audio_cache.is_empty(),
        "line_audio_cache should be deferred on large workspace startup"
    );
    assert!(
        state.prefilter_cache.is_empty(),
        "prefilter_cache should be deferred on large workspace startup"
    );
    assert!(
        !state.audio_player.has_loaded_audio(),
        "shot preview WAV should not be mixed before user presses Play on large workspace"
    );

    // Pressing Play lazily prepares shot audio player even before visiting Sound tab
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    assert!(
        state.audio_player.has_loaded_audio(),
        "TogglePlay should lazily load shot audio preview"
    );
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);

    // Switching to Sound tab lazily populates line_audio_cache and prefilter_cache
    state.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    assert!(
        state.line_audio_cache.contains_key("ln_01"),
        "entering Sound tab should lazily populate line_audio_cache"
    );
    assert!(
        state.prefilter_cache.contains_key("ln_01"),
        "entering Sound tab should lazily populate prefilter_cache"
    );

    let _ = fs::remove_dir_all(&dir);
}
