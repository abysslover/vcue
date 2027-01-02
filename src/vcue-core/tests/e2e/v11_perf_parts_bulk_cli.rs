//! V11 Wave 1 verification (Items 1, 2, 4, 5, 6):
//! 1. Externalized compact `work/history/snap_<sha256_16>.json` eliminating `vcue_history.json`
//!    write amplification, reload + undo/redo round-trip, and legacy inline migration.
//! 2. `vcue import-take --dir --changed-only` and `vcue import-voice --dir --changed-only`.
//! 3. `clean_user_facing_direction` stripping internal bracket tags and review/avoid metadata.
//! 4. Part (`부`) hierarchy above Act, `part_borders` in waveform summary, and `--part`
//!    export of MP4 + `.srt` (00:00:00,000-based) + sliced BGM.
//! 5. `vcue bgm-label` renaming BGM candidate with Undo support.

use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    clean_user_facing_direction, compute_chapter_waveform_summary, dispatch,
    import_chapter_bgm_candidate, load_v4_workspace, redo_v4, save_v4_workspace_pair, undo_v4,
    DispatchOptions,
};
use vcue_model::{
    effective_part_label, sha256_bytes, BgmRegion, Chapter, FileRef, Line, ProjectHistoryV4,
    ProjectV4, QualityTier, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin, HISTORY_V4_FILENAME,
    SCHEMA_HISTORY_V4, SCHEMA_PROJECT_V4,
};
use vcue_splice::{find_ffmpeg_bin, probe_video_info, synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let base = crate::base_temp_dir();
    let dir = base.join(format!("vcue_v11_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

fn write_tone_wav(path: &Path, duration_sec: f32, freq_hz: f32, amp: f32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * duration_sec).round().max(1.0) as usize;
    let samples: Vec<f32> = (0..total)
        .map(|i| {
            let t = i as f32 / sr as f32;
            amp * (2.0 * std::f32::consts::PI * freq_hz * t).sin()
        })
        .collect();
    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    write_wav_file(path, &wav, WavFormat::Pcm16).expect("write wav");
}

fn make_real_mp4(path: &Path, label: &str, frames: u32, seed: u64) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir mp4 parent");
    }
    let spec = SynthVisualSpec::new(320, 180, 24, frames, seed, SynthTierStyle::Standard, label);
    synthesize_shot_mp4(path, &spec).expect("synthesize mp4");
}

fn mk_shot(
    id: &str,
    dur: u32,
    part_label: Option<&str>,
    act_label: Option<&str>,
    lines: Vec<ShotLineRef>,
) -> Shot {
    Shot {
        id: id.to_string(),
        title: format!("Shot {id}"),
        direction: format!("Direction for {id}"),
        duration_frames: dur,
        lines,
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: QualityTier::Standard,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: part_label.map(str::to_string),
        act_label: act_label.map(str::to_string),
    }
}

#[test]
fn test_1_history_externalization_size_roundtrip_and_legacy_migration() {
    let ws = temp_ws("history_ext");

    let mut shot_ids = Vec::new();
    let mut shots = Vec::new();
    let mut lines = Vec::new();
    for i in 1..=20u32 {
        let sid = format!("sh_{i:02}");
        let lid = format!("ln_{i:02}");
        shot_ids.push(sid.clone());
        lines.push(Line {
            id: lid.clone(),
            speaker: "노아".to_string(),
            text: format!("창세기 9장 {i}절 테스트 대사 본문입니다. 충분히 긴 텍스트를 넣어 스냅샷 크기를 확보합니다."),
            tts_text: None,
            voice_id: "voice_noah".to_string(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: false,
        });
        shots.push(mk_shot(
            &sid,
            72,
            None,
            Some(if i <= 10 { "1부 1막: 복과 명령" } else { "2부 3막: 포도원" }),
            vec![ShotLineRef {
                line_id: lid,
                offset_frames: 0,
            }],
        ));
    }

    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v11_hist".to_string(),
            title: "V11 History Test".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids,
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines,
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut history = ProjectHistoryV4::new();

    // Push 32 distinct undo steps on the 20-shot project
    for step in 0..32u32 {
        history.push_undo(format!("edit_step_{step:02}"), project.clone());
        project.shot_mut("sh_01").unwrap().duration_frames = 72 + step + 1;
    }
    save_v4_workspace_pair(&ws, &project, &history).expect("save pair");

    let hist_path = ws.join(HISTORY_V4_FILENAME);
    let hist_size = fs::metadata(&hist_path).expect("stat history").len();
    assert!(
        hist_size < 32 * 1024,
        "vcue_history.json must stay < 32 KiB after 32 snapshots, got {hist_size} bytes"
    );

    let snap_dir = ws.join("work/history");
    let snap_files: Vec<PathBuf> = fs::read_dir(&snap_dir)
        .expect("read work/history")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("snap_") && n.ends_with(".json"))
        })
        .collect();
    assert_eq!(snap_files.len(), 32, "expected 32 externalized snapshot files");

    // Reload from disk and verify undo & redo restore exact project state
    let (mut reloaded_proj, mut reloaded_hist) = load_v4_workspace(&ws).expect("reload");
    assert_eq!(reloaded_proj.shot("sh_01").unwrap().duration_frames, 104);
    assert_eq!(reloaded_hist.undo_stack.len(), 32);
    assert!(reloaded_hist.undo_stack[0].snapshot.is_none());
    assert!(reloaded_hist.undo_stack[0].snapshot_file.is_some());

    let undone_label = undo_v4(&ws, &mut reloaded_proj, &mut reloaded_hist).expect("undo_v4");
    assert_eq!(undone_label, "edit_step_31");
    assert_eq!(reloaded_proj.shot("sh_01").unwrap().duration_frames, 103);

    let redone_label = redo_v4(&ws, &mut reloaded_proj, &mut reloaded_hist).expect("redo_v4");
    assert_eq!(redone_label, "edit_step_31");
    assert_eq!(reloaded_proj.shot("sh_01").unwrap().duration_frames, 104);

    // Legacy inline migration: both legacy "project" and "snapshot" keys load, undo, and migrate
    let snap_before_a = reloaded_proj.clone();
    let mut snap_before_b = reloaded_proj.clone();
    snap_before_b.shot_mut("sh_02").unwrap().duration_frames = 96;

    let legacy_json = json!({
        "schema": SCHEMA_HISTORY_V4,
        "undo_stack": [
            { "label": "legacy_project_key", "project": snap_before_a },
            { "label": "legacy_snapshot_key", "snapshot": snap_before_b }
        ],
        "redo_stack": [],
        "selected_shot_id": "sh_01",
        "playhead_frame": 0,
        "seam_reviews": {},
        "active_repair_id": null
    });
    fs::write(&hist_path, serde_json::to_vec_pretty(&legacy_json).unwrap()).expect("write legacy");

    let (mut leg_proj, mut leg_hist) = load_v4_workspace(&ws).expect("load legacy inline history");
    assert_eq!(leg_hist.undo_stack.len(), 2);
    assert!(leg_hist.undo_stack[0].snapshot.is_some());
    assert!(leg_hist.undo_stack[1].snapshot.is_some());

    // Undo works on legacy inline entry and save_atomic migrates + prunes old 32 snap files
    let lbl = undo_v4(&ws, &mut leg_proj, &mut leg_hist).expect("undo legacy");
    assert_eq!(lbl, "legacy_snapshot_key");
    assert_eq!(leg_proj.shot("sh_02").unwrap().duration_frames, 96);

    let migrated_text = fs::read_to_string(&hist_path).expect("read migrated");
    assert!(migrated_text.contains("snapshot_file"));
    assert!(!migrated_text.contains("\"project\":"));

    let remaining_snaps: Vec<_> = fs::read_dir(&snap_dir)
        .expect("read snap dir after prune")
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("snap_") && n.ends_with(".json"))
        })
        .collect();
    assert!(
        remaining_snaps.len() <= 2,
        "unreferenced legacy snapshots must be pruned, found {}",
        remaining_snaps.len()
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_2_bulk_changed_only_take_and_voice_import() {
    let ws = temp_ws("bulk_import");
    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v11_bulk".to_string(),
            title: "V11 Bulk CLI Test".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["sh_01".into(), "sh_02".into(), "sh_03".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "line_explicit".into(),
                speaker: "노아".into(),
                text: "첫 번째 대사".into(),
                tts_text: None,
                voice_id: "voice_noah".into(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_sub_only".into(),
                speaker: "내레이터".into(),
                text: "자막 전용 문구".into(),
                tts_text: None,
                voice_id: String::new(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: true,
            },
            Line {
                id: "line_s2_only".into(),
                speaker: "셈".into(),
                text: "두 번째 샷 단독 대사".into(),
                tts_text: None,
                voice_id: "voice_shem".into(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_s3_a".into(),
                speaker: "함".into(),
                text: "세 번째 샷 첫 대사".into(),
                tts_text: None,
                voice_id: "voice_ham".into(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "line_s3_b".into(),
                speaker: "야벳".into(),
                text: "세 번째 샷 둘째 대사".into(),
                tts_text: None,
                voice_id: "voice_japheth".into(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            mk_shot(
                "sh_01",
                48,
                None,
                None,
                vec![
                    ShotLineRef { line_id: "line_explicit".into(), offset_frames: 0 },
                    ShotLineRef { line_id: "line_sub_only".into(), offset_frames: 24 },
                ],
            ),
            mk_shot(
                "sh_02",
                48,
                None,
                None,
                vec![ShotLineRef { line_id: "line_s2_only".into(), offset_frames: 0 }],
            ),
            mk_shot(
                "sh_03",
                72,
                None,
                None,
                vec![
                    ShotLineRef { line_id: "line_s3_a".into(), offset_frames: 0 },
                    ShotLineRef { line_id: "line_s3_b".into(), offset_frames: 36 },
                ],
            ),
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &proj, &ProjectHistoryV4::new()).expect("seed ws");

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // Part A: import-take --dir --changed-only
    let film_dir = ws.join("incoming_takes");
    make_real_mp4(&film_dir.join("sh_01.mp4"), "sh_01_v1", 48, 101);
    make_real_mp4(&film_dir.join("sh_02.mp4"), "sh_02_v1", 48, 102);

    let out1 = dispatch(
        "import-take",
        &json!({ "dir": film_dir.display().to_string(), "changed_only": true }),
        &opts,
    );
    assert!(out1.ok, "1st import-take failed: {}", out1.human_text);
    assert_eq!(out1.data["summary"]["imported"].as_array().unwrap().len(), 2);
    assert_eq!(out1.data["summary"]["unchanged_shots"].as_array().unwrap().len(), 0);

    // Modify ONLY sh_02.mp4, leave sh_01.mp4 identical -> 2nd run imports ONLY sh_02 in 1 save
    make_real_mp4(&film_dir.join("sh_02.mp4"), "sh_02_v2", 48, 202);
    let out2 = dispatch(
        "import-take",
        &json!({ "dir": film_dir.display().to_string(), "changed_only": true }),
        &opts,
    );
    assert!(out2.ok, "2nd import-take failed: {}", out2.human_text);
    let imp2 = out2.data["summary"]["imported"].as_array().unwrap();
    let unch2 = out2.data["summary"]["unchanged_shots"].as_array().unwrap();
    assert_eq!(imp2.len(), 1);
    assert_eq!(imp2[0]["shot_id"], "sh_02");
    assert_eq!(unch2.len(), 1);
    assert_eq!(unch2[0], "sh_01");

    let (p_after_take, h_after_take) = load_v4_workspace(&ws).expect("load after take");
    assert_eq!(p_after_take.takes.len(), 3, "2 initial + 1 modified take");
    assert_eq!(h_after_take.undo_stack.len(), 2, "1 undo entry per batch save");

    // Part B: import-voice --dir --changed-only
    let voice_dir = ws.join("incoming_voices");
    write_tone_wav(&voice_dir.join("line_explicit.wav"), 0.8, 220.0, 0.25);
    write_tone_wav(&voice_dir.join("line_sub_only.wav"), 0.5, 240.0, 0.25);
    write_tone_wav(&voice_dir.join("sh_02.wav"), 0.9, 330.0, 0.25);
    write_tone_wav(&voice_dir.join("sh_03_01.wav"), 0.7, 392.0, 0.25);
    write_tone_wav(&voice_dir.join("sh_03_02.wav"), 0.7, 440.0, 0.25);

    let v1 = dispatch(
        "import-voice",
        &json!({ "dir": voice_dir.display().to_string(), "changed_only": true }),
        &opts,
    );
    assert!(v1.ok, "1st import-voice failed: {}", v1.human_text);
    assert_eq!(v1.data["summary"]["imported"].as_array().unwrap().len(), 4);
    assert_eq!(v1.data["summary"]["unchanged_lines"].as_array().unwrap().len(), 0);

    let (p_v1, h_v1) = load_v4_workspace(&ws).expect("load after voice 1");
    assert_eq!(h_v1.undo_stack.len(), 3, "1 single undo entry for voice batch");
    assert!(p_v1.line("line_sub_only").unwrap().audio.is_none(), "subtitle_only must be skipped");
    for lid in ["line_explicit", "line_s2_only", "line_s3_a", "line_s3_b"] {
        let ln = p_v1.line(lid).unwrap();
        assert!(ln.audio.is_some(), "line '{lid}' must have audio");
        assert_eq!(
            ln.audio_text_sha256.as_deref(),
            Some(sha256_bytes(ln.text.as_bytes()).as_str()),
            "audio_text_sha256 must match line.text"
        );
    }

    // 2nd run with identical WAVs + --changed-only -> all 4 skipped, 0 new undo entries
    let v2 = dispatch(
        "import-voice",
        &json!({ "dir": voice_dir.display().to_string(), "changed_only": true }),
        &opts,
    );
    assert!(v2.ok, "2nd import-voice failed: {}", v2.human_text);
    assert_eq!(v2.data["summary"]["imported"].as_array().unwrap().len(), 0);
    assert_eq!(v2.data["summary"]["unchanged_lines"].as_array().unwrap().len(), 4);

    let (_p_v2, h_v2) = load_v4_workspace(&ws).expect("load after voice 2");
    assert_eq!(h_v2.undo_stack.len(), 3, "unchanged batch must not push undo");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_3_clean_user_facing_direction() {
    assert_eq!(
        clean_user_facing_direction(
            "[silent_person_20step] | 이른 아침 | must_review: check hands"
        ),
        "이른 아침"
    );
    assert_eq!(
        clean_user_facing_direction(
            "[lipsync_s2v] [extra_tag] 노아가 하늘을 본다 | avoid: modern clothes | must_review: lip sync"
        ),
        "노아가 하늘을 본다"
    );
    assert_eq!(
        clean_user_facing_direction(
            "must_review: check robe | [silent_person_20step] | 무지개가 뜬다 | 표정(noah): 경외"
        ),
        "무지개가 뜬다 | 표정(noah): 경외"
    );
    assert_eq!(clean_user_facing_direction("순수한 연출 문장"), "순수한 연출 문장");
    assert_eq!(clean_user_facing_direction("[silent_person_20step]"), "");
}

#[test]
fn test_4_part_hierarchy_waveform_borders_and_per_part_export() {
    let ws = temp_ws("part_export");

    assert_eq!(effective_part_label(None, Some("1부 1막: 복과 명령")).as_deref(), Some("1부"));
    assert_eq!(effective_part_label(None, Some("2부 3막: 포도원")).as_deref(), Some("2부"));
    assert_eq!(effective_part_label(None, Some("Part 2 Act 3")).as_deref(), Some("Part 2"));
    assert_eq!(effective_part_label(Some("3부"), Some("1부 1막")).as_deref(), Some("3부"));

    // Create 4 real shot MP4s (2 in 1부 = 96f, 2 in 2부 = 120f) + 2 voiced WAVs + 1 chapter-spanning BGM
    let takes_dir = ws.join("media/takes");
    let mut takes = Vec::new();
    let specs = [
        ("s1", 48u32, 301u64),
        ("s2", 48u32, 302u64),
        ("s3", 60u32, 303u64),
        ("s4", 60u32, 304u64),
    ];
    for (sid, frames, seed) in specs {
        let rel = format!("media/takes/{sid}.mp4");
        let abs = takes_dir.join(format!("{sid}.mp4"));
        make_real_mp4(&abs, sid, frames, seed);
        let fref = FileRef::from_file(&abs, &rel).expect("hash take");
        takes.push(Take {
            id: format!("tk_{sid}"),
            shot_id: sid.to_string(),
            origin: TakeOrigin::Imported,
            video: fref,
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: Some("none".to_string()),
        });
    }

    let v1_abs = ws.join("audio/lines/l1.wav");
    let v2_abs = ws.join("audio/lines/l2.wav");
    write_tone_wav(&v1_abs, 1.0, 261.63, 0.25);
    write_tone_wav(&v2_abs, 1.0, 329.63, 0.25);
    let v1_ref = FileRef::from_file(&v1_abs, "audio/lines/l1.wav").expect("hash v1");
    let v2_ref = FileRef::from_file(&v2_abs, "audio/lines/l2.wav").expect("hash v2");

    let bgm_abs = ws.join("audio/bgm/chapter_score.wav");
    write_tone_wav(&bgm_abs, 12.0, 196.0, 0.20);
    let bgm_ref = FileRef::from_file(&bgm_abs, "audio/bgm/chapter_score.wav").expect("hash bgm");

    let mut s1 = mk_shot(
        "s1",
        48,
        None,
        Some("1부 1막: 복과 명령"),
        vec![ShotLineRef { line_id: "l1".into(), offset_frames: 0 }],
    );
    s1.selected_take_id = Some("tk_s1".into());
    s1.approved_take_id = Some("tk_s1".into());

    let mut s2 = mk_shot("s2", 48, None, Some("1부 2막: 언약과 무지개"), vec![]);
    s2.selected_take_id = Some("tk_s2".into());
    s2.approved_take_id = Some("tk_s2".into());

    let mut s3 = mk_shot(
        "s3",
        60,
        None,
        Some("2부 3막: 포도원과 장막"),
        vec![ShotLineRef { line_id: "l2".into(), offset_frames: 0 }],
    );
    s3.selected_take_id = Some("tk_s3".into());
    s3.approved_take_id = Some("tk_s3".into());

    let mut s4 = mk_shot("s4", 60, None, Some("2부 4막: 뒷걸음"), vec![]);
    s4.selected_take_id = Some("tk_s4".into());
    s4.approved_take_id = Some("tk_s4".into());

    let l1_text = "1부 첫 번째 대사";
    let l2_text = "2부 첫 번째 대사";
    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v11_parts".to_string(),
            title: "V11 Two-Part Chapter".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".into(), "s2".into(), "s3".into(), "s4".into()],
            bgm_regions: vec![BgmRegion {
                id: "bgm_full_chapter".into(),
                audio: bgm_ref,
                start: ShotAnchor { shot_id: "s1".into(), offset_frames: 0 },
                end: ShotAnchor { shot_id: "s4".into(), offset_frames: 60 },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -12.0,
                fade_in_ms: 200,
                fade_out_ms: 200,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![
            Line {
                id: "l1".into(),
                speaker: "노아".into(),
                text: l1_text.into(),
                tts_text: None,
                voice_id: "voice_noah".into(),
                audio: Some(v1_ref),
                audio_text_sha256: Some(sha256_bytes(l1_text.as_bytes())),
                subtitle_only: false,
            },
            Line {
                id: "l2".into(),
                speaker: "셈".into(),
                text: l2_text.into(),
                tts_text: None,
                voice_id: "voice_shem".into(),
                audio: Some(v2_ref),
                audio_text_sha256: Some(sha256_bytes(l2_text.as_bytes())),
                subtitle_only: false,
            },
        ],
        shots: vec![s1, s2, s3, s4],
        takes,
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    save_v4_workspace_pair(&ws, &project, &ProjectHistoryV4::new()).expect("save 2-part ws");

    // Check chapter_part_labels and waveform part_borders
    assert_eq!(project.chapter_part_labels(), vec!["1부".to_string(), "2부".to_string()]);
    let wf = compute_chapter_waveform_summary(&ws, &project, 120);
    assert_eq!(wf.part_borders.len(), 2);
    assert_eq!(wf.part_borders[0].1, "1부");
    assert_eq!(wf.part_borders[1].1, "2부");
    assert!((wf.part_borders[1].0 - (96.0 / 216.0)).abs() < 0.01);

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };
    let ffmpeg = find_ffmpeg_bin().expect("find ffmpeg");

    // Export Part 1 ("1부"): 96 frames, 1 voice, 1 sliced BGM, SRT starts at 00:00:00,000
    let p1_mp4 = ws.join("exports/part1.mp4");
    let r1 = dispatch(
        "v4-export",
        &json!({ "out": p1_mp4.display().to_string(), "part": "1부" }),
        &opts,
    );
    assert!(r1.ok, "export --part 1부 failed: {}", r1.human_text);
    assert_eq!(r1.data["report"]["total_frames"], 96);
    assert_eq!(r1.data["report"]["probed_frames"], 96);
    assert_eq!(r1.data["report"]["voice_count"], 1);
    assert_eq!(r1.data["report"]["bgm_count"], 1);
    assert_eq!(probe_video_info(&ffmpeg, &p1_mp4).unwrap().frame_count, 96);
    let p1_srt = fs::read_to_string(p1_mp4.with_extension("srt")).expect("read part1 srt");
    assert!(p1_srt.contains("00:00:00,000 -->"));
    assert!(p1_srt.contains("1부 첫 번째 대사"));
    assert!(!p1_srt.contains("2부 첫 번째 대사"));

    // Export Part 2 ("2부"): 120 frames, 1 voice, 1 sliced BGM (source_in_ms shifted), SRT starts at 00:00:00,000
    let p2_mp4 = ws.join("exports/part2.mp4");
    let r2 = dispatch(
        "v4-export",
        &json!({ "out": p2_mp4.display().to_string(), "part": "2부" }),
        &opts,
    );
    assert!(r2.ok, "export --part 2부 failed: {}", r2.human_text);
    assert_eq!(r2.data["report"]["total_frames"], 120);
    assert_eq!(r2.data["report"]["probed_frames"], 120);
    assert_eq!(r2.data["report"]["voice_count"], 1);
    assert_eq!(r2.data["report"]["bgm_count"], 1);
    assert_eq!(probe_video_info(&ffmpeg, &p2_mp4).unwrap().frame_count, 120);
    let p2_srt = fs::read_to_string(p2_mp4.with_extension("srt")).expect("read part2 srt");
    assert!(p2_srt.contains("00:00:00,000 -->"));
    assert!(p2_srt.contains("2부 첫 번째 대사"));
    assert!(!p2_srt.contains("1부 첫 번째 대사"));

    // Standalone export-subtitles --part 2 (numeric shorthand matching "2부")
    let standalone_srt = ws.join("exports/only_part2.srt");
    let rs = dispatch(
        "export-subtitles",
        &json!({ "out": standalone_srt.display().to_string(), "part": 2 }),
        &opts,
    );
    assert!(rs.ok, "export-subtitles --part 2 failed: {}", rs.human_text);
    assert_eq!(rs.data["cue_count"], 1);
    let standalone_txt = fs::read_to_string(&standalone_srt).expect("read standalone srt");
    assert!(standalone_txt.starts_with("1\n00:00:00,000 -->"));
    assert!(standalone_txt.contains("2부 첫 번째 대사"));

    // Non-matching part fails with clear error
    let r_bad = dispatch(
        "v4-export",
        &json!({ "out": ws.join("exports/part9.mp4").display().to_string(), "part": "9부" }),
        &opts,
    );
    assert!(!r_bad.ok);
    assert!(r_bad.human_text.contains("no shots match part"));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn test_5_bgm_label_cli_and_undo() {
    let ws = temp_ws("bgm_label");
    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v11_bgm".to_string(),
            title: "V11 BGM Label Test".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![mk_shot("s1", 48, None, None, vec![])],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut history = ProjectHistoryV4::new();

    let src_bgm = ws.join("incoming_bgm.wav");
    write_tone_wav(&src_bgm, 2.0, 220.0, 0.25);
    let cand = import_chapter_bgm_candidate(
        &ws,
        &mut project,
        &mut history,
        &src_bgm,
        "Initial Draft",
        42,
        "daegum",
        "intro-main",
        2,
    )
    .expect("import bgm candidate");
    assert_eq!(cand.id, "bgm_cand_0001");
    save_v4_workspace_pair(&ws, &project, &history).expect("save bgm ws");

    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(ws.clone()),
    };

    // Rename candidate via `vcue bgm-label`
    let out = dispatch(
        "bgm-label",
        &json!({ "id": "bgm_cand_0001", "label": "A 대금 언약" }),
        &opts,
    );
    assert!(out.ok, "bgm-label failed: {}", out.human_text);
    assert_eq!(out.data["label"], "A 대금 언약");

    let (mut p_after, mut h_after) = load_v4_workspace(&ws).expect("reload after rename");
    assert_eq!(
        p_after.chapter.bgm_candidate("bgm_cand_0001").unwrap().label,
        "A 대금 언약"
    );

    // Undo restores previous label cleanly
    let _ = undo_v4(&ws, &mut p_after, &mut h_after).expect("undo rename");
    assert_eq!(
        p_after.chapter.bgm_candidate("bgm_cand_0001").unwrap().label,
        "Initial Draft"
    );

    // Forbidden middle dot is stripped; blank label is rejected
    let out_dot = dispatch(
        "bgm-label",
        &json!({ "id": "bgm_cand_0001", "label": "A\u{00B7}대금" }),
        &opts,
    );
    assert!(out_dot.ok);
    assert_eq!(out_dot.data["label"], "A 대금");

    let out_blank = dispatch(
        "bgm-label",
        &json!({ "id": "bgm_cand_0001", "label": "   " }),
        &opts,
    );
    assert!(!out_blank.ok);

    let _ = fs::remove_dir_all(&ws);
}
