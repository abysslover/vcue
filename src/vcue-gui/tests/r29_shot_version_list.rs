//! R29 Task 2 regression tests: always-visible per-shot version list, newest-first ordering,
//! file-mtime vs unknown timestamp labeling, origin/seed/tier/selected/approved badges,
//! preview-only clicks (no selection/approval/disk mutation, <=100ms, 0 media reads on UI thread),
//! dedicated undoable selection button preserving approval state, tampered-take protection, and
//! repair drawer label rename ("원본"/"Original" -> "선택된 버전"/"Selected") across all locales.

use cosmic_text::{FontSystem, SwashCache};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_gui::{
    classify_take_origin, render_frame_to_png, render_to_buffer, ShotVersionOrigin, WorkbenchState,
    WorkbenchTab,
};
use vcue_gui_primitives::controls::{Action, Controls};
use vcue_gui_primitives::i18n::{I18n, BUILTIN_EN_JSON, BUILTIN_KO_JSON};
use vcue_gui_primitives::prefs::CONFIG_DIR_ENV;
use vcue_model::{
    sha256_file, Chapter, FileRef, Line, ProjectV4, QualityTier, Recipe, Repair, RepairAfter, Shot,
    ShotLineRef, Take, TakeOrigin, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let p = std::env::temp_dir().join(format!(
        "vcue_r29_ver_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn read_self_io_read_bytes() -> u64 {
    let Ok(txt) = fs::read_to_string("/proc/self/io") else {
        return 0;
    };
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("read_bytes:") {
            if let Ok(v) = rest.trim().parse::<u64>() {
                return v;
            }
        }
    }
    0
}

fn generate_solid_mp4(path: &Path, color: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create media parent");
    }
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=320x180:r=24:d=1.0"),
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

fn set_file_mtime_secs_ago(path: &Path, secs_ago: u64) {
    let target = SystemTime::now() - Duration::from_secs(secs_ago);
    let secs = target
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_700_000_000);
    let st = Command::new("touch")
        .args(["-d", &format!("@{secs}")])
        .arg(path)
        .status()
        .expect("run touch");
    assert!(st.success(), "touch failed for {}", path.display());
}

fn make_take(
    ws: &Path,
    id: &str,
    shot_id: &str,
    origin: TakeOrigin,
    rel_path: &str,
    seed: Option<u64>,
    tier: Option<QualityTier>,
    repair_id: Option<&str>,
) -> Take {
    let abs = ws.join(rel_path);
    let sha = if abs.is_file() {
        sha256_file(&abs).expect("hash mp4")
    } else {
        "0".repeat(64)
    };
    Take {
        id: id.to_string(),
        shot_id: shot_id.to_string(),
        origin,
        video: FileRef {
            path: rel_path.to_string(),
            sha256: sha,
        },
        in_frame: 0,
        frame_count: 24,
        parent_take_id: None,
        repair_id: repair_id.map(ToOwned::to_owned),
        recipe: seed.map(|s| Recipe {
            engine: "comfyui:minimax_h3_ref2va".to_string(),
            workflow_sha: "wf_test".to_string(),
            prompt: "test prompt".to_string(),
            seed: s,
            inputs: Vec::new(),
            steps: None, role_inputs: Vec::new(),
        }),
        quality_tier: tier,
        first_frame_sha256: None,
    }
}

#[test]
fn repair_panel_labels_renamed_across_all_locales() {
    assert!(!BUILTIN_KO_JSON.contains('\u{00B7}'));
    assert!(!BUILTIN_EN_JSON.contains('\u{00B7}'));

    let ko = I18n::new("ko", &[]);
    assert_eq!(ko.t("video.take_base_short"), "선택된 버전");
    assert_eq!(ko.tf("video.take_base", &[("id", "t1")]), "선택된 버전 (t1)");
    assert!(!ko.t("video.take_base_short").contains("원본"));
    assert!(!ko.t("video.take_base").contains("원본"));

    let en = I18n::new("en", &[]);
    assert_eq!(en.t("video.take_base_short"), "Selected");
    assert_eq!(en.tf("video.take_base", &[("id", "t1")]), "Selected (t1)");
    assert!(!en.t("video.take_base_short").contains("Original"));
    assert!(!en.t("video.take_base").contains("Original"));
}

#[test]
fn shot_version_list_ordering_metadata_preview_only_and_undoable_select() {
    let _guard = serial_guard();
    let cfg = temp_dir("cfg");
    let ws = temp_dir("ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    let p_imp = ws.join("media/takes/s1_imp.mp4");
    let p_vcue = ws.join("media/takes/s1_gen.mp4");
    let p_batch = ws.join("media/takes/s1_batch_draft_0001.mp4");
    let p_rep = ws.join("media/takes/s1_rep.mp4");
    generate_solid_mp4(&p_imp, "red");
    generate_solid_mp4(&p_vcue, "green");
    generate_solid_mp4(&p_batch, "blue");
    generate_solid_mp4(&p_rep, "yellow");

    // Distinct mtimes so newest-first order is strictly:
    // t_batch (newest, 10s ago) > t_rep (60s ago) > t_vcue (180s ago) > t_imp (360s ago) > t_missing (None)
    set_file_mtime_secs_ago(&p_imp, 360);
    set_file_mtime_secs_ago(&p_vcue, 180);
    set_file_mtime_secs_ago(&p_rep, 60);
    set_file_mtime_secs_ago(&p_batch, 10);

    let t_imp = make_take(
        &ws,
        "take_s1_imp",
        "s1",
        TakeOrigin::Imported,
        "media/takes/s1_imp.mp4",
        None,
        Some(QualityTier::Draft),
        None,
    );
    let t_vcue = make_take(
        &ws,
        "take_s1_vcue",
        "s1",
        TakeOrigin::Generated,
        "media/takes/s1_gen.mp4",
        Some(4242),
        Some(QualityTier::Standard),
        None,
    );
    let t_batch = make_take(
        &ws,
        "take_s1_batch_draft_0001",
        "s1",
        TakeOrigin::Generated,
        "media/takes/s1_batch_draft_0001.mp4",
        Some(9001),
        Some(QualityTier::Draft),
        None,
    );
    let t_rep = make_take(
        &ws,
        "take_s1_rep",
        "s1",
        TakeOrigin::Repaired,
        "media/takes/s1_rep.mp4",
        Some(777),
        Some(QualityTier::Highlight),
        Some("rep_01"),
    );
    let t_missing = make_take(
        &ws,
        "take_s1_missing",
        "s1",
        TakeOrigin::Imported,
        "media/takes/does_not_exist.mp4",
        None,
        None,
        None,
    );

    assert_eq!(classify_take_origin(&t_imp), ShotVersionOrigin::Imported);
    assert_eq!(classify_take_origin(&t_vcue), ShotVersionOrigin::VcueGenerated);
    assert_eq!(classify_take_origin(&t_batch), ShotVersionOrigin::BatchQueue);
    assert_eq!(classify_take_origin(&t_rep), ShotVersionOrigin::Repair);

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "r29_ver_ch".to_string(),
            title: "R29 Version List".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![Shot {
            id: "s1".to_string(),
            title: "Shot 1".to_string(),
            direction: "Test shot".to_string(),
            duration_frames: 24,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: Some("take_s1_vcue".to_string()),
            approved_take_id: Some("take_s1_imp".to_string()),
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        }],
        takes: vec![t_imp, t_vcue, t_rep, t_batch, t_missing],
        repairs: vec![Repair {
            id: "rep_01".to_string(),
            base_take_id: "take_s1_imp".to_string(),
            defect: [4, 12],
            before_frame: 2,
            after: RepairAfter::KeepAfter { frame: 14 },
            instruction: "fix seam".to_string(),
            candidate_take_ids: vec!["take_s1_rep".to_string()],
            chosen_take_id: None,
        }],
        sets: Vec::new(),
    };
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save project");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert!(
        state.project_loaded,
        "workspace failed to load: {:?}",
        state.load_errors
    );
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.wait_for_background_jobs();

    // 1. Verify newest-first ordering and all required metadata fields (ko)
    let entries = state.shot_version_entries();
    let ids: Vec<&str> = entries.iter().map(|e| e.take_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "take_s1_batch_draft_0001",
            "take_s1_rep",
            "take_s1_vcue",
            "take_s1_imp",
            "take_s1_missing",
        ],
        "versions must be sorted newest-first by file mtime with missing files last"
    );

    // Check origin labels, file mtime label vs "모름", seed, tier, selected/approved flags
    assert_eq!(entries[0].origin_label, "대기열");
    assert!(entries[0].time_label.starts_with("파일 수정:"));
    assert_eq!(entries[0].seed, Some(9001));
    assert!(entries[0].seed_label.contains("9001"));
    assert!(entries[0].tier_label.contains("초안"));
    assert!(!entries[0].is_selected && !entries[0].is_approved);

    assert_eq!(entries[1].origin_label, "수리");
    assert!(entries[1].time_label.starts_with("파일 수정:"));
    assert_eq!(entries[1].seed, Some(777));
    assert!(entries[1].tier_label.contains("하이라이트"));

    assert_eq!(entries[2].origin_label, "VCUE 생성");
    assert!(entries[2].is_selected && !entries[2].is_approved);

    assert_eq!(entries[3].origin_label, "가져옴");
    assert_eq!(entries[3].seed, None);
    assert!(!entries[3].is_selected && entries[3].is_approved);

    assert!(
        entries[4].time_label.contains("모름"),
        "missing take file must show '모름', got {}",
        entries[4].time_label
    );

    // 2. Render Video tab into buffer and verify version list hit targets exist outside repair panel
    let mut controls = Controls::default();
    let mut fs_ctx = FontSystem::new();
    let mut swash = SwashCache::new();
    let mut buf = vec![0u32; 1366 * 840];
    render_to_buffer(&state, &mut controls, &mut fs_ctx, &mut swash, &mut buf, 1366, 840);

    let has_preview_hit = controls
        .hits
        .iter()
        .any(|h| h.action == Action::PreviewShotTake("take_s1_batch_draft_0001".to_string()));
    let has_choose_hit = controls
        .hits
        .iter()
        .any(|h| h.action == Action::SelectTake("take_s1_batch_draft_0001".to_string()));
    let selected_has_choose_hit = controls
        .hits
        .iter()
        .any(|h| h.action == Action::SelectTake("take_s1_vcue".to_string()));
    assert!(has_preview_hit, "version card must expose PreviewShotTake hit target");
    assert!(has_choose_hit, "non-selected version must expose dedicated SelectTake button");
    assert!(
        !selected_has_choose_hit,
        "already-selected version should not expose redundant SelectTake button"
    );

    // 3. Clicking a version item (PreviewShotTake) MUST only preview/play:
    //    - <= 100ms & 0 full-media reads on UI thread
    //    - does NOT mutate selected_take_id, approved_take_id, dirty, or vcue_project.json
    let disk_before = fs::read(ws.join(PROJECT_V4_FILENAME)).expect("read project before");
    let io_before = read_self_io_read_bytes();
    let t0 = Instant::now();
    state.apply_action(Action::PreviewShotTake(
        "take_s1_batch_draft_0001".to_string(),
    ));
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let io_delta = read_self_io_read_bytes().saturating_sub(io_before);
    assert!(
        elapsed_ms <= 100.0,
        "PreviewShotTake took {elapsed_ms:.2}ms (>100ms)"
    );
    assert_eq!(io_delta, 0, "PreviewShotTake must not read media on UI thread");
    assert!(state.playing, "clicking a version item should start preview playback");
    assert_eq!(
        state.active_preview_take().map(|t| t.id.as_str()),
        Some("take_s1_batch_draft_0001")
    );
    let shot_after_preview = state.current_shot().unwrap();
    assert_eq!(
        shot_after_preview.selected_take_id.as_deref(),
        Some("take_s1_vcue"),
        "preview click must NOT change selected_take_id"
    );
    assert_eq!(
        shot_after_preview.approved_take_id.as_deref(),
        Some("take_s1_imp"),
        "preview click must NOT change approved_take_id"
    );
    assert!(!state.dirty, "preview click must NOT mark workspace dirty");
    assert_eq!(
        fs::read(ws.join(PROJECT_V4_FILENAME)).expect("read project after preview"),
        disk_before,
        "preview click must NOT rewrite vcue_project.json"
    );
    state.wait_for_background_jobs();
    assert!(
        state.current_proxy_frame().is_some(),
        "background worker should decode previewed version frame"
    );

    // 4. Dedicated "이 버전 선택" (Action::SelectTake) updates selected_take_id,
    //    preserves approved_take_id, and supports Action::Undo!
    state.apply_action(Action::SelectTake("take_s1_batch_draft_0001".to_string()));
    let shot_after_select = state.current_shot().unwrap();
    assert_eq!(
        shot_after_select.selected_take_id.as_deref(),
        Some("take_s1_batch_draft_0001")
    );
    assert_eq!(
        shot_after_select.approved_take_id.as_deref(),
        Some("take_s1_imp"),
        "selecting another version must NOT alter approved_take_id"
    );

    state.apply_action(Action::Undo);
    let shot_after_undo = state.current_shot().unwrap();
    assert_eq!(
        shot_after_undo.selected_take_id.as_deref(),
        Some("take_s1_vcue"),
        "Undo must restore previous selected_take_id"
    );
    assert_eq!(
        shot_after_undo.approved_take_id.as_deref(),
        Some("take_s1_imp"),
        "Undo must still preserve approved_take_id"
    );

    // 5. Tampered take preview must be blocked by worker hash verification
    fs::write(&p_rep, b"tampered-mp4-bytes").expect("tamper p_rep");
    state.apply_action(Action::PreviewShotTake("take_s1_rep".to_string()));
    state.wait_for_background_jobs();
    assert!(
        state.current_proxy_frame().is_none(),
        "tampered take must never display a decoded frame"
    );
    assert!(!state.playing, "tampered take must stop playback");

    // 6. Offscreen PNG render check (RSS <= 100 MiB)
    let png_path = ws.join("out_video_versions.png");
    let report = render_frame_to_png(&mut state, 1366, 840, &png_path).expect("render png");
    assert!(png_path.is_file());
    assert!(
        report.rss_mib <= 100.0,
        "offscreen render RSS exceeded 100 MiB: {:.2} MiB",
        report.rss_mib
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}

fn generate_solid_mp4_secs(path: &Path, color: &str, secs: f64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create media parent");
    }
    let dur = format!("{secs:.1}");
    let st = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=160x90:r=24:d={dur}"),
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

fn tick_for_seconds(state: &mut WorkbenchState, secs: f64, expected_shot: usize, expected_take: &str) {
    let steps = (secs * 24.0).round() as usize;
    for step in 0..steps {
        state.poll_background_tasks();
        state.tick_playback(1000.0 / 24.0);
        assert_eq!(
            state.selected_shot, expected_shot,
            "step {step}: jumped to shot #{} instead of staying on shot #{expected_shot}",
            state.selected_shot
        );
        assert_eq!(
            state.active_preview_take().map(|t| t.id.as_str()),
            Some(expected_take),
            "step {step}: active preview take drifted from {expected_take}"
        );
    }
}

#[test]
fn p1_1_non_first_shot_version_preview_select_external_save_and_audio_isolation() {
    let _guard = serial_guard();
    let cfg = temp_dir("p1_1_cfg");
    let ws = temp_dir("p1_1_ws");
    std::env::set_var(CONFIG_DIR_ENV, &cfg);

    // 4 shots, each 5.0 seconds (120 frames at 24 fps), shot #2 has two takes, shot #0 has audio WAV.
    let mut shots = Vec::new();
    let mut takes = Vec::new();
    let mut shot_ids = Vec::new();
    for (i, color) in ["red", "green", "blue", "yellow"].iter().enumerate() {
        let sid = format!("s{i}");
        shot_ids.push(sid.clone());
        let rel_a = format!("media/takes/{sid}_a.mp4");
        generate_solid_mp4_secs(&ws.join(&rel_a), color, 5.0);
        let mut t_a = make_take(
            &ws,
            &format!("tk_{sid}_a"),
            &sid,
            TakeOrigin::Imported,
            &rel_a,
            Some(100 + i as u64),
            Some(QualityTier::Standard),
            None,
        );
        t_a.frame_count = 120;
        takes.push(t_a);

        if i == 2 {
            let rel_b = format!("media/takes/{sid}_b.mp4");
            generate_solid_mp4_secs(&ws.join(&rel_b), "cyan", 5.0);
            let mut t_b = make_take(
                &ws,
                &format!("tk_{sid}_b"),
                &sid,
                TakeOrigin::Generated,
                &rel_b,
                Some(999),
                Some(QualityTier::Highlight),
                None,
            );
            t_b.frame_count = 120;
            takes.push(t_b);
        }

        shots.push(Shot {
            id: sid.clone(),
            title: format!("Shot {i}"),
            direction: format!("Dir {i}"),
            duration_frames: 120,
            lines: if i == 0 {
                vec![ShotLineRef {
                    line_id: "l0".to_string(),
                    offset_frames: 0,
                }]
            } else {
                Vec::new()
            },
            sheet_ids: Vec::new(),
            selected_take_id: Some(format!("tk_{sid}_a")),
            approved_take_id: None,
            quality_tier: QualityTier::Standard,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: true,
            part_label: None,
            act_label: None,
        });
    }

    // Create real voice WAV only for shot #0 (shot #2 is silent).
    let wav_rel = "audio/l0.wav";
    let wav_abs = ws.join(wav_rel);
    fs::create_dir_all(wav_abs.parent().unwrap()).expect("create audio dir");
    write_wav_pcm16(
        &wav_abs,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples: vec![0.1f32; 48_000],
        },
    )
    .expect("write wav");
    let wav_sha = sha256_file(&wav_abs).expect("hash wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "r33_p1_1".to_string(),
            title: "R33 P1-1".to_string(),
            fps: 24,
            width: 160,
            height: 90,
            shot_ids,
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![Line {
            id: "l0".to_string(),
            speaker: "Noah".to_string(),
            text: "Shot zero line".to_string(),
            tts_text: None,
            voice_id: String::new(),
            audio: Some(FileRef {
                path: wav_rel.to_string(),
                sha256: wav_sha,
            }),
            audio_text_sha256: None,
            subtitle_only: false,
        }],
        shots,
        takes,
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    proj.save_atomic(&ws.join(PROJECT_V4_FILENAME))
        .expect("save project");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("ko"));
    assert!(state.project_loaded);
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    state.wait_for_background_jobs();

    // 1. Play shot #0 first so audio_player loads shot #0's WAV.
    state.apply_action(Action::SelectShot(0));
    state.apply_action(Action::TogglePlay);
    assert!(
        state.audio_player.has_loaded_audio(),
        "shot #0 should load its voice WAV"
    );
    assert!(
        state
            .audio_player
            .loaded_wav_path()
            .is_some_and(|p| p.to_string_lossy().contains("shot_s0_mix.wav")),
        "expected shot_s0_mix.wav loaded, got {:?}",
        state.audio_player.loaded_wav_path()
    );

    // 2. Switch to shot #2 (silent) -> stale shot #0 audio MUST be unloaded immediately!
    state.apply_action(Action::SelectShot(2));
    assert!(
        !state.audio_player.has_loaded_audio(),
        "switching to shot #2 must clear shot #0's loaded audio source"
    );

    // 3. In full-chapter mode, clicking selected version AND another version on shot #2
    //    must stay on shot #2 and that version across 3.0 seconds of tick_playback!
    state.apply_action(Action::PreviewShotTake("tk_s2_a".to_string()));
    assert!(state.playing);
    assert!(
        !state.audio_player.has_loaded_audio(),
        "previewing silent shot #2 must never play stale shot #0 audio"
    );
    tick_for_seconds(&mut state, 3.0, 2, "tk_s2_a");
    assert!(
        state.playhead_frame >= 60,
        "playhead should advance ~72 frames in 3s, got {}",
        state.playhead_frame
    );

    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::PreviewShotTake("tk_s2_b".to_string()));
    tick_for_seconds(&mut state, 3.0, 2, "tk_s2_b");
    assert!(state.playhead_frame >= 60);

    // 4. Pause then resume while previewing tk_s2_b stays on shot #2 and tk_s2_b.
    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::PreviewShotTake("tk_s2_b".to_string()));
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    tick_for_seconds(&mut state, 2.5, 2, "tk_s2_b");

    // 5. While playing shot #2, clicking "이 버전 선택" (SelectTake) keeps playing on shot #2.
    state.playing = false;
    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::TogglePlay);
    tick_for_seconds(&mut state, 1.0, 2, "tk_s2_a");
    state.apply_action(Action::SelectTake("tk_s2_b".to_string()));
    assert!(state.playing);
    tick_for_seconds(&mut state, 2.5, 2, "tk_s2_b");

    // 6. Shot loop mode + PreviewShotTake loops cleanly inside shot #2 for 6.0s (> 5s shot).
    state.playing = false;
    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::SetReviewLoopMode(1));
    state.apply_action(Action::PreviewShotTake("tk_s2_b".to_string()));
    tick_for_seconds(&mut state, 6.0, 2, "tk_s2_b");

    // 7. Continuous chapter playback on shot #2 when another program saves vcue_project.json
    //    must keep playing from shot #2 (never jump back to shot #0)!
    state.playing = false;
    state.apply_action(Action::SetReviewLoopMode(0));
    state.apply_action(Action::SelectShot(2));
    state.apply_action(Action::TogglePlay);
    tick_for_seconds(&mut state, 1.5, 2, "tk_s2_b");
    let frame_before_save = state.playhead_frame;
    let raw = fs::read_to_string(ws.join(PROJECT_V4_FILENAME)).expect("read proj");
    fs::write(ws.join(PROJECT_V4_FILENAME), format!("{raw}\n")).expect("touch proj");
    assert!(state.poll_external_disk_changes(), "expected external reload");
    assert!(state.playing, "playback should remain active across external save");
    assert_eq!(state.selected_shot, 2, "external save must keep shot #2");
    tick_for_seconds(&mut state, 1.5, 2, "tk_s2_b");
    assert!(
        state.playhead_frame > frame_before_save,
        "playhead must advance past {} after external save, got {}",
        frame_before_save,
        state.playhead_frame
    );

    std::env::remove_var(CONFIG_DIR_ENV);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&cfg);
}
