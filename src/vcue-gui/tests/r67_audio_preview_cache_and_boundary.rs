//! R67 (VCUE v0.0.56) regression tests for audio preview cache invalidation & shot boundaries:
//! 1. Stale on-disk `shot_<id>_mix.wav` files from a previous session (legacy files with no
//!    sidecar OR old sidecar after `shots[].lines` / 2-speaker edits) are NEVER reused after
//!    restart, Watch chapter mix rebuild, or direct Video single-shot playback.
//! 2. Rebuilding or loading a keyed `chapter_bgm_preview_mix_<key12>.wav` purges stale
//!    `shot_*_mix.wav` files and dead-PID `.shot_*` temp files while keeping live-PID temps.
//! 3. External `shots[].lines` edits (hot-reload AND 3-way persist merge), on-disk tampering of
//!    `shot_<id>_mix.wav`, `LoopSeamBefore`, and removing all audible sources from a shot all
//!    invalidate stale audio cleanly with zero bleed across adjacent shots.

use std::env;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use vcue_audio::{read_wav_file, write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    export_v4_chapter_with_mode, load_v4_workspace, save_v4_workspace_pair, ExportMode,
};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    BgmMixConfig, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier,
    Repair, RepairAfter, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin,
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
    let d = base.join(format!("vcue_r67_audio_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

struct FakePwCatEnv {
    prev_path: Option<String>,
    prev_audio: Option<String>,
    prev_cfg: Option<String>,
    dir: PathBuf,
}

impl FakePwCatEnv {
    fn install(cfg: &Path) -> Self {
        let dir = temp_dir("fakebin");
        let bin = dir.join("pw-cat");
        let script = r#"#!/bin/sh
while dd bs=16384 count=1 of=/dev/null 2>/dev/null; do
  sleep 0.06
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
            dir,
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
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn write_tone_wav(path: &Path, dur_sec: f64, freq_hz: f32, amp: f32, channels: u16) {
    let sr = 48_000usize;
    let total = (dur_sec * sr as f64).round() as usize;
    let mut samples = Vec::with_capacity(total * channels as usize);
    for i in 0..total {
        let v = amp * (TAU * freq_hz * (i as f32 / sr as f32)).sin();
        for _ in 0..channels {
            samples.push(v);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir wav");
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
}

fn slice_rms(w: &WavAudio, start_sec: f64, dur_sec: f64) -> f32 {
    let ch = w.channels as usize;
    let sr = w.sample_rate as f64;
    let s = (start_sec * sr).round() as usize;
    let n = ((dur_sec * sr).round() as usize).min(w.frame_count().saturating_sub(s));
    let mut acc = 0.0f64;
    for f in s..(s + n) {
        for c in 0..ch {
            let v = w.samples[f * ch + c] as f64;
            acc += v * v;
        }
    }
    (acc / ((n * ch).max(1) as f64)).sqrt() as f32
}

fn slice_max_abs_diff(a: &WavAudio, a_s: usize, b: &WavAudio, b_s: usize, frames: usize) -> f32 {
    assert_eq!(a.sample_rate, b.sample_rate);
    assert_eq!(a.channels, b.channels);
    let ch = a.channels as usize;
    let mut diff = 0.0f32;
    for f in 0..frames {
        for c in 0..ch {
            let va = a.samples[(a_s + f) * ch + c];
            let vb = b.samples[(b_s + f) * ch + c];
            diff = diff.max((va - vb).abs());
        }
    }
    diff
}

fn generate_solid_mp4(path: &Path, color: &str, secs: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir mp4");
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
        ])
        .arg(path)
        .status()
        .expect("ffmpeg");
    assert!(st.success(), "ffmpeg failed");
}

fn make_shot(id: &str, title: &str, duration_frames: u32, lines: Vec<ShotLineRef>) -> Shot {
    Shot {
        id: id.to_string(),
        title: title.to_string(),
        direction: title.to_string(),
        duration_frames,
        quality_tier: QualityTier::Standard,
        sheet_ids: Vec::new(),
        lines,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        selected_take_id: None,
        approved_take_id: None,
        blocking: None,
        act_label: Some("Act 2".to_string()),
        part_label: None,
    }
}

/// Build a 3-shot workspace modeling `ws_gen09`'s `a2.02` -> `a2.03` (2 speakers: f12 셈 + f48
/// 하나님) -> `a2.04a` (하나님) sequence, with quiet continuous BGM and loud distinct voices.
fn build_gen09_a2_audio_workspace(ws: &Path) -> ProjectV4 {
    let bgm_rel = "audio/bgm/theme.wav";
    let noah_rel = "audio/lines/a2_02_noah.wav";
    let shem_rel = "audio/lines/a2_03_shem.wav";
    let god1_rel = "audio/lines/a2_03_god.wav";
    let god2_rel = "audio/lines/a2_04a_god.wav";

    write_tone_wav(&ws.join(bgm_rel), 20.0, 95.0, 0.08, 2);
    write_tone_wav(&ws.join(noah_rel), 1.0, 260.0, 0.45, 1);
    write_tone_wav(&ws.join(shem_rel), 0.9, 520.0, 0.45, 1);
    write_tone_wav(&ws.join(god1_rel), 2.5, 155.0, 0.50, 1);
    write_tone_wav(&ws.join(god2_rel), 2.5, 185.0, 0.50, 1);

    let bgm_ref = FileRef::from_file(ws.join(bgm_rel), bgm_rel).expect("hash bgm");
    let noah_ref = FileRef::from_file(ws.join(noah_rel), noah_rel).expect("hash noah");
    let shem_ref = FileRef::from_file(ws.join(shem_rel), shem_rel).expect("hash shem");
    let god1_ref = FileRef::from_file(ws.join(god1_rel), god1_rel).expect("hash god1");
    let god2_ref = FileRef::from_file(ws.join(god2_rel), god2_rel).expect("hash god2");

    let shots = vec![
        make_shot(
            "gen09.a2.02",
            "Noah rain",
            120,
            vec![ShotLineRef {
                line_id: "ln_noah".to_string(),
                offset_frames: 60, // +2.5s..+3.5s
            }],
        ),
        make_shot(
            "gen09.a2.03",
            "Shem + God (2 speakers)",
            144, // 6.0s
            vec![
                ShotLineRef {
                    line_id: "ln_shem".to_string(),
                    offset_frames: 12, // +0.5s..+1.4s
                },
                ShotLineRef {
                    line_id: "ln_god1".to_string(),
                    offset_frames: 48, // +2.0s..+4.5s
                },
            ],
        ),
        make_shot(
            "gen09.a2.04a",
            "God covenant",
            120, // 5.0s
            vec![ShotLineRef {
                line_id: "ln_god2".to_string(),
                offset_frames: 6, // +0.25s..+2.75s
            }],
        ),
    ];

    let lines = vec![
        Line {
            id: "ln_noah".to_string(),
            speaker: "노아".to_string(),
            text: "비가 다시 내리는구나.".to_string(),
            tts_text: None,
            voice_id: "noah".to_string(),
            audio: Some(noah_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
        Line {
            id: "ln_shem".to_string(),
            speaker: "셈".to_string(),
            text: "어, 비가 온다!".to_string(),
            tts_text: None,
            voice_id: "shem".to_string(),
            audio: Some(shem_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
        Line {
            id: "ln_god1".to_string(),
            speaker: "하나님".to_string(),
            text: "내가 내 언약을 너희와 너희 후손과".to_string(),
            tts_text: None,
            voice_id: "god".to_string(),
            audio: Some(god1_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
        Line {
            id: "ln_god2".to_string(),
            speaker: "하나님".to_string(),
            text: "너희와 함께한 모든 생물에게 세우리니".to_string(),
            tts_text: None,
            voice_id: "god".to_string(),
            audio: Some(god2_ref),
            audio_text_sha256: None,
            subtitle_only: false,
        },
    ];

    let proj = ProjectV4 {
        schema: vcue_model::SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r67".to_string(),
            title: "R67 Audio Cache Audit".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec![
                "gen09.a2.02".into(),
                "gen09.a2.03".into(),
                "gen09.a2.04a".into(),
            ],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            bgm_regions: vec![BgmRegion {
                id: "bgm_01".to_string(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: "gen09.a2.02".to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: "gen09.a2.04a".to_string(),
                    offset_frames: 120,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -12.0,
                duck_db: -10.0,
                fade_in_ms: 150,
                fade_out_ms: 150,
            }],
            bgm_mix: Some(BgmMixConfig {
                under_god_db: Some(-28.0),
                under_talk_db: -10.0,
                god_fade_down_ms: 250,
                god_fade_up_ms: 250,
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
    proj.validate().expect("valid proj");
    save_v4_workspace_pair(ws, &proj, &ProjectHistoryV4::new()).expect("save ws");
    proj
}

#[test]
fn r67_stale_on_disk_shot_mix_never_reused_after_restart_or_line_update() {
    let _g = serial_guard();
    let cfg = temp_dir("cfg_restart");
    let ws = temp_dir("ws_restart");
    let _env = FakePwCatEnv::install(&cfg);

    let proj = build_gen09_a2_audio_workspace(&ws);
    let preview_dir = ws.join("work").join("preview_audio");
    fs::create_dir_all(&preview_dir).expect("mkdir preview");

    // 1. Seed legacy stale `shot_*_mix.wav` files (NO sidecar, simulating pre-v0.0.56 files
    //    like `ws_gen09`'s `12-29 17:05` shot mixes) + one dead-PID temp + one live-PID temp.
    let stale_a202 = preview_dir.join("shot_gen09.a2.02_mix.wav");
    let stale_a203 = preview_dir.join("shot_gen09.a2.03_mix.wav");
    let stale_a204a = preview_dir.join("shot_gen09.a2.04a_mix.wav");
    write_tone_wav(&stale_a202, 5.0, 440.0, 0.01, 2);
    write_tone_wav(&stale_a203, 6.0, 440.0, 0.01, 2); // missing Shem & God!
    write_tone_wav(&stale_a204a, 5.0, 440.0, 0.01, 2);

    let mut child = Command::new("/bin/true").spawn().expect("spawn true");
    let dead_pid = child.id();
    let _ = child.wait();
    let dead_shot_tmp = preview_dir.join(format!(".shot_pad_gen09.a2.03.tmp.{dead_pid}.1.wav"));
    let live_shot_tmp = preview_dir.join(format!(
        ".shot_pad_gen09.a2.03.tmp.{}.77.wav",
        std::process::id()
    ));
    fs::write(&dead_shot_tmp, b"orphaned").expect("write dead tmp");
    fs::write(&live_shot_tmp, b"live").expect("write live tmp");

    // 2. Open Watch tab and play -> builds keyed `chapter_bgm_preview_mix_<key12>.wav` and MUST
    //    purge all legacy stale `shot_*_mix.wav` files + dead-PID shot temp (preserving live temp).
    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.apply_action(Action::TogglePlay);
    assert!(s.v0.chapter_audio_loaded);
    assert!(
        !stale_a202.exists() && !stale_a203.exists() && !stale_a204a.exists(),
        "building/loading chapter mix must purge legacy unkeyed stale shot_*_mix.wav files"
    );
    assert!(!dead_shot_tmp.exists(), "dead-PID shot temp must be purged");
    assert!(live_shot_tmp.exists(), "live-PID shot temp must be preserved");
    s.apply_action(Action::TogglePlay); // pause

    // 3. Switch to Video tab on 2-speaker `a2.03` -> builds fresh `shot_gen09.a2.03_mix.wav`
    //    matching export slice (BOTH Shem at +0.5s..+1.4s AND God at +2.0s..+4.5s!).
    let exp1 = export_v4_chapter_with_mode(
        &ws,
        &proj,
        &ws.join("exports").join("exp_2spk.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("export 1");
    let exp1_wav = read_wav_file(&exp1.master_wav).expect("read exp1");

    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(1)); // gen09.a2.03
    s.apply_action(Action::TogglePlay);
    assert!(stale_a203.is_file(), "fresh shot_gen09.a2.03_mix.wav must be written");
    let shot3_2spk = read_wav_file(&stale_a203).expect("read fresh a2.03");
    let shem_rms = slice_rms(&shot3_2spk, 0.6, 0.6);
    let god_rms = slice_rms(&shot3_2spk, 2.5, 1.5);
    assert!(
        shem_rms > 0.20 && god_rms > 0.20,
        "2-speaker shot a2.03 must contain BOTH Shem ({shem_rms:.3}) and God ({god_rms:.3})"
    );
    let diff_vs_exp = slice_max_abs_diff(&shot3_2spk, 0, &exp1_wav, 5 * 48_000, 6 * 48_000);
    assert!(
        diff_vs_exp <= 2e-3,
        "2-speaker shot_gen09.a2.03_mix.wav must match export slice bit-for-bit, max_diff={diff_vs_exp}"
    );

    // 4. Tamper `shot_gen09.a2.03_mix.wav` on disk while GUI is STILL open (in-memory cache key
    //    populated!) -> next TogglePlay MUST detect on-disk mismatch and regenerate!
    s.apply_action(Action::TogglePlay); // pause
    write_tone_wav(&stale_a203, 6.0, 999.0, 0.002, 2);
    s.apply_action(Action::TogglePlay);
    let shot3_rebuilt = read_wav_file(&stale_a203).expect("read rebuilt a2.03");
    assert!(
        slice_rms(&shot3_rebuilt, 2.5, 1.5) > 0.20,
        "tampered shot_gen09.a2.03_mix.wav must be detected and regenerated"
    );
    drop(s);

    // 5. Simulate `Pri-Director-Critique` moving God's line (`ln_god1`) OUT of `a2.03` into a new
    //    shot `gen09.a2.03d` before `a2.04a` while leaving the old `shot_gen09.a2.03_mix.wav` +
    //    its old sidecar on disk across restart!
    let (mut p2, h2) = load_v4_workspace(&ws).expect("reload proj");
    p2.shot_mut("gen09.a2.03")
        .unwrap()
        .lines
        .retain(|r| r.line_id != "ln_god1");
    p2.shots.push(make_shot(
        "gen09.a2.03d",
        "God covenant part 1",
        96, // 4.0s
        vec![ShotLineRef {
            line_id: "ln_god1".to_string(),
            offset_frames: 12, // +0.5s..+3.0s
        }],
    ));
    p2.chapter.shot_ids = vec![
        "gen09.a2.02".into(),
        "gen09.a2.03".into(),
        "gen09.a2.03d".into(),
        "gen09.a2.04a".into(),
    ];
    p2.validate().expect("valid p2");
    save_v4_workspace_pair(&ws, &p2, &h2).expect("save p2");

    // Reopen workspace directly in Video tab (standalone padded-window path, NO new chapter mix yet!)
    // -> old `shot_gen09.a2.03_mix.wav` MUST NOT be reused; God's voice must be GONE from a2.03!
    let mut s2 = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s2.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s2.apply_action(Action::SelectShot(1)); // gen09.a2.03 (now Shem-only!)
    s2.apply_action(Action::TogglePlay);
    let shot3_after_split = read_wav_file(&stale_a203).expect("read updated a2.03");
    let shem_after = slice_rms(&shot3_after_split, 0.6, 0.6);
    let god_slot_after = slice_rms(&shot3_after_split, 2.5, 1.5);
    assert!(
        shem_after > 0.20,
        "Shem voice must remain audible in a2.03 after split ({shem_after:.3})"
    );
    assert!(
        god_slot_after < 0.05,
        "stale God voice MUST NOT bleed/replay in a2.03 after moving ln_god1 to a2.03d! rms={god_slot_after:.3}"
    );

    // Adjacent shots `a2.03d` (God part 1) and `a2.04a` (God part 2) play cleanly with zero bleed!
    s2.apply_action(Action::SelectShot(2)); // gen09.a2.03d
    s2.apply_action(Action::TogglePlay);
    let shot3d_wav = read_wav_file(preview_dir.join("shot_gen09.a2.03d_mix.wav")).expect("a2.03d");
    assert!(
        slice_rms(&shot3d_wav, 0.8, 1.5) > 0.20,
        "a2.03d must contain moved God line"
    );
    assert!(
        slice_rms(&shot3d_wav, 3.3, 0.6) < 0.05,
        "a2.03d tail after God finishes must be quiet (no overflow/bleed)"
    );

    s2.apply_action(Action::SelectShot(3)); // gen09.a2.04a
    s2.apply_action(Action::TogglePlay);
    let shot4a_wav = read_wav_file(preview_dir.join("shot_gen09.a2.04a_mix.wav")).expect("a2.04a");
    assert!(
        slice_rms(&shot4a_wav, 0.5, 1.8) > 0.20,
        "a2.04a must play God covenant part 2 cleanly"
    );
    assert!(
        slice_rms(&shot4a_wav, 3.2, 1.2) < 0.05,
        "a2.04a tail after God finishes must be quiet"
    );

    drop(s2);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

#[test]
fn r67_external_lines_hot_reload_3way_merge_seam_loop_and_silent_shot_invalidation() {
    let _g = serial_guard();
    let cfg = temp_dir("cfg_live");
    let ws = temp_dir("ws_live");
    let _env = FakePwCatEnv::install(&cfg);

    let mut proj = build_gen09_a2_audio_workspace(&ws);
    // Add a real take + repair on `gen09.a2.03` so we can also test `Action::LoopSeamBefore`!
    let mp4_rel = "media/takes/a2_03_v1.mp4";
    generate_solid_mp4(&ws.join(mp4_rel), "blue", 2.0);
    let take_ref = FileRef::from_file(ws.join(mp4_rel), mp4_rel).expect("hash mp4");
    proj.takes.push(Take {
        id: "tk_a203_base".to_string(),
        shot_id: "gen09.a2.03".to_string(),
        origin: TakeOrigin::Generated,
        video: take_ref.clone(),
        in_frame: 0,
        frame_count: 144,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    });
    proj.takes.push(Take {
        id: "tk_a203_cand".to_string(),
        shot_id: "gen09.a2.03".to_string(),
        origin: TakeOrigin::Repaired,
        video: take_ref,
        in_frame: 0,
        frame_count: 144,
        parent_take_id: Some("tk_a203_base".to_string()),
        repair_id: Some("rep_a203".to_string()),
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    });
    proj.shot_mut("gen09.a2.03").unwrap().selected_take_id = Some("tk_a203_base".to_string());
    proj.repairs.push(Repair {
        id: "rep_a203".to_string(),
        base_take_id: "tk_a203_base".to_string(),
        defect: [24, 48],
        before_frame: 20,
        after: RepairAfter::KeepAfter { frame: 60 },
        instruction: "fix seam".to_string(),
        candidate_take_ids: vec!["tk_a203_cand".to_string()],
        chosen_take_id: None,
    });
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("save ws");

    let preview_dir = ws.join("work").join("preview_audio");
    let shot3_path = preview_dir.join("shot_gen09.a2.03_mix.wav");

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    s.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(Action::SelectShot(1)); // gen09.a2.03 (Shem + God)
    s.apply_action(Action::TogglePlay);
    assert!(shot3_path.is_file());
    assert!(slice_rms(&read_wav_file(&shot3_path).expect("read"), 2.5, 1.5) > 0.20);
    s.apply_action(Action::TogglePlay); // pause

    // A. External hot-reload changing ONLY `shots[].lines` (removing `ln_god1` from `a2.03`):
    //    must immediately purge stale `shot_gen09.a2.03_mix.wav` and play fresh Shem-only audio!
    {
        let (mut ext, ext_h) = load_v4_workspace(&ws).expect("load ext");
        ext.shot_mut("gen09.a2.03")
            .unwrap()
            .lines
            .retain(|r| r.line_id != "ln_god1");
        save_v4_workspace_pair(&ws, &ext, &ext_h).expect("save ext");
    }
    assert!(s.poll_external_disk_changes());
    assert!(
        !shot3_path.exists(),
        "external shots[].lines hot-reload must purge stale shot_gen09.a2.03_mix.wav from disk"
    );
    s.apply_action(Action::TogglePlay);
    let after_hot_reload = read_wav_file(&shot3_path).expect("read hot reloaded a2.03");
    assert!(
        slice_rms(&after_hot_reload, 2.5, 1.5) < 0.05,
        "after external removal of ln_god1, a2.03 must no longer play God's voice"
    );
    s.apply_action(Action::TogglePlay); // pause

    // B. External `shots[].lines` edit (re-adding `ln_god1`) absorbed via 3-way persist merge
    //    when GUI saves a local non-audio change (`SetShotTier`) WITHOUT polling first!
    {
        let (mut ext, ext_h) = load_v4_workspace(&ws).expect("load ext 2");
        ext.shot_mut("gen09.a2.03").unwrap().lines.push(ShotLineRef {
            line_id: "ln_god1".to_string(),
            offset_frames: 48,
        });
        save_v4_workspace_pair(&ws, &ext, &ext_h).expect("save ext 2");
    }
    // Local change triggers 3-way merge in `disk_watch.rs` (takes/shot_order unchanged!):
    s.apply_action(Action::SetShotTier(1, 2)); // Highlight
    assert!(
        !shot3_path.exists(),
        "3-way persist merge absorbing external shots[].lines edit must purge stale shot mix"
    );
    s.apply_action(Action::TogglePlay);
    let after_merge = read_wav_file(&shot3_path).expect("read merged a2.03");
    assert!(
        slice_rms(&after_merge, 2.5, 1.5) > 0.20,
        "3-way merge absorbing re-added ln_god1 must regenerate audio with God's voice"
    );
    s.apply_action(Action::TogglePlay); // pause

    // C. Mutate `shots[].lines` in-memory right before `Action::LoopSeamBefore` -> seam loop
    //    MUST detect stale shot mix and rebuild before looping!
    s.project
        .shot_mut("gen09.a2.03")
        .unwrap()
        .lines
        .retain(|r| r.line_id != "ln_god1");
    s.apply_action(Action::LoopSeamBefore);
    let after_seam = read_wav_file(&shot3_path).expect("read seam a2.03");
    assert!(
        slice_rms(&after_seam, 2.5, 1.5) < 0.05,
        "LoopSeamBefore must refresh stale shot mix before looping"
    );
    s.apply_action(Action::StopLoop);

    // D. Removing ALL audible sources from `a2.03` (lines + BGM) must delete stale
    //    `shot_gen09.a2.03_mix.wav` + sidecar and unload audio_player!
    s.project.shot_mut("gen09.a2.03").unwrap().lines.clear();
    s.project.chapter.bgm_regions.clear();
    s.apply_action(Action::TogglePlay);
    assert!(
        !shot3_path.exists(),
        "shot with zero audible sources must delete stale shot_gen09.a2.03_mix.wav"
    );
    assert!(
        !s.audio_player.has_loaded_audio(),
        "audio_player must unload audio when shot has zero audible sources"
    );

    drop(s);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
