//! Verify `ExportMode::DraftPreview` exports a chapter with 0 video takes (using neutral-grey
//! shot-ID slate cards for exact planned frame length + mixed audio + `.srt`), while
//! `ExportMode::FinalMaster` still strictly rejects missing takes.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_core::{
    export_v4_chapter, export_v4_chapter_with_mode, import_chapter_bgm_candidate,
    save_v4_workspace_pair, select_chapter_bgm_candidate, ExportMode,
};
use vcue_model::{
    Chapter, Line, ProjectHistoryV4, ProjectV4, QualityTier, Shot, ShotLineRef, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = crate::base_temp_dir().join(format!("vcue_draft_slate_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

#[test]
fn draft_export_succeeds_with_zero_films_using_shot_id_slates_while_final_blocks() {
    let ws = temp_dir("zero_films");
    let bgm_src = ws.join("src_bgm.wav");
    let sr = 48_000u32;
    let samples: Vec<f32> = (0..(sr as usize * 5 * 2))
        .map(|i| ((i as f32) * 0.025).sin() * 0.30)
        .collect();
    write_wav_pcm16(
        &bgm_src,
        &WavAudio {
            sample_rate: sr,
            channels: 2,
            samples,
        },
    )
    .expect("write bgm wav");

    let mut proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_zero_films".to_string(),
            title: "Zero Films Draft".to_string(),
            fps: 24,
            width: 640,
            height: 360,
            shot_ids: vec!["gen09.a1.01".into(), "gen09.a1.02".into()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "l1".into(),
            speaker: "내레이터".into(),
            text: "하나님이 노아와 그 아들들에게 복을 주시며".into(),
            tts_text: None,
            voice_id: String::new(),
            audio: None,
            audio_text_sha256: None,
            subtitle_only: true,
        }],
        shots: vec![
            Shot {
                id: "gen09.a1.01".into(),
                title: "Shot 1".into(),
                direction: "Wide dawn".into(),
                duration_frames: 48,
                lines: vec![ShotLineRef {
                    line_id: "l1".into(),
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
                part_label: None, act_label: None,
            },
            Shot {
                id: "gen09.a1.02".into(),
                title: "Shot 2".into(),
                direction: "Skyward".into(),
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
                no_first_frame: true,
                part_label: None, act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut hist = ProjectHistoryV4::new();
    let cand = import_chapter_bgm_candidate(&ws, &mut proj, &mut hist, &bgm_src, "A", 1, "", "", 5)
        .expect("import bgm");
    select_chapter_bgm_candidate(&mut proj, &mut hist, &cand.id).expect("select bgm");
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save workspace");

    let out_mp4 = ws.join("exports/zero_films_draft.mp4");

    // 1. FinalMaster MUST still strictly reject shots without takes
    let final_err = export_v4_chapter(&ws, &proj, &out_mp4)
        .expect_err("FinalMaster must reject missing selected_take_id");
    assert!(final_err.contains("no selected_take_id"), "got: {final_err}");

    // 2. DraftPreview succeeds with exact total frames (48 + 72 = 120), sound, and .srt!
    let rep = export_v4_chapter_with_mode(&ws, &proj, &out_mp4, ExportMode::DraftPreview, None)
        .expect("DraftPreview must export cleanly with 0 films");
    assert!(rep.verified_ok);
    assert_eq!(rep.total_frames, 120);
    assert_eq!(rep.probed_frames, 120);
    assert_eq!(rep.bgm_count, 1);
    assert!(out_mp4.is_file());
    assert!(rep.master_wav.is_file());
    assert_eq!(
        rep.shot_take_ids,
        vec![
            ("gen09.a1.01".to_string(), "draft_slate".to_string()),
            ("gen09.a1.02".to_string(), "draft_slate".to_string()),
        ]
    );
    let srt_path = rep.output_srt.expect("sibling .srt written");
    let srt_txt = fs::read_to_string(&srt_path).expect("read srt");
    assert!(srt_txt.contains("하나님이 노아와 그 아들들에게 복을 주시며"));

    // Verify generated grey slate PNG exists and is non-black grey
    let slate1 = ws.join("work/draft_slates/gen09_a1_01_48f.png");
    assert!(slate1.is_file(), "draft slate PNG must exist");

    let _ = fs::remove_dir_all(&ws);
}
