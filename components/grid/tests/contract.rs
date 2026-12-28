use vcue_grid::*;
use vcue_model::*;

#[test]
fn h3_and_wan_latent_grids_snap_accurately() {
    for k in 0..20u32 {
        let h3 = 5 + 17 * k;
        assert!(is_valid_grid(h3, LatentGrid::H3));
        assert_eq!(snap_up(h3, LatentGrid::H3), h3);
        assert_eq!(snap_up(h3 + 1, LatentGrid::H3), h3 + 17);

        let wan = 1 + 4 * k;
        assert!(is_valid_grid(wan, LatentGrid::Wan));
        assert_eq!(snap_up(wan, LatentGrid::Wan), wan);
        assert_eq!(snap_up(wan + 1, LatentGrid::Wan), wan + 4);
    }
    assert_eq!(snap_nearest(100, LatentGrid::H3), 107);
    assert_eq!(snap_nearest(95, LatentGrid::H3), 90);
    assert_eq!(render_frames_with_head_trim(209, 9, LatentGrid::H3), 226);
    assert_eq!(render_frames_with_head_trim(72, 9, LatentGrid::Wan), 81);
}

#[test]
fn audio_first_plan_and_ripple_sync_keep_timeline_contiguous() {
    let plan = plan_segment_from_audio(4000, 500, 500, 24, 9, LatentGrid::H3);
    assert_eq!(plan.content_frames, 120);
    assert_eq!(plan.render_frames, 141);
    assert!(!plan.exceeds_1344_cap);

    let long_plan = plan_segment_from_audio(12_000, 0, 0, 24, 9, LatentGrid::H3);
    assert!(long_plan.exceeds_1344_cap);

    let mk = |id: &str, start: u32, dur: u32, cue: &str| MicroSegment {
        id: id.to_string(),
        scene_id: "sc1".to_string(),
        shot_id: id.to_string(),
        order: 0,
        start_frame: start,
        duration_frames: dur,
        render_frames: render_frames_with_head_trim(dur, 9, LatentGrid::H3),
        head_trim_frames: 9,
        grid: LatentGrid::H3,
        audio_cue_ids: vec![cue.to_string()],
        character_ids: vec![],
        active_views: vec![],
        color_space: ColorSpace::Bt709,
        png_ledger_dir: None,
        png_ledger: vec![],
        must_review: false,
        status: SegmentStatus::Planned,
        repairs: vec![],
    };

    let mut tl = Timeline {
        schema: SCHEMA_TIMELINE.to_string(),
        id: "gen_09".to_string(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![
            AudioCue {
                id: "c1".to_string(),
                speaker: "narrator".to_string(),
                text: "a".to_string(),
                tts_text: None,
                wav_path: None,
                start_ms: 0,
                end_ms: 4000,
                speech_spans_ms: vec![],
                silence_clamped: false,
                fade_ms: 120,
            },
            AudioCue {
                id: "c2".to_string(),
                speaker: "noah".to_string(),
                text: "b".to_string(),
                tts_text: None,
                wav_path: None,
                start_ms: 4000,
                end_ms: 8000,
                speech_spans_ms: vec![],
                silence_clamped: false,
                fade_ms: 120,
            },
        ],
        segments: vec![mk("s1", 0, 96, "c1"), mk("s2", 96, 96, "c2")],
        bgm_cue_id: None,
    };

    let rep = extend_segment_ripple(&mut tl, "s1", 24).expect("extend s1");
    assert_eq!(rep.total_frames, 216);
    assert_eq!(tl.segments[1].start_frame, 120);
    assert_eq!(tl.audio_cues[1].start_ms, 5000);

    let rep2 = insert_segment_ripple(&mut tl, 1, mk("s_mid", 0, 48, "c_mid"));
    assert_eq!(rep2.total_frames, 264);
    assert_eq!(tl.segments[1].start_frame, 120);
    assert_eq!(tl.segments[2].start_frame, 168);
    assert_eq!(tl.audio_cues[1].start_ms, 7000);
}

#[test]
fn engine_overlap_profiles_match_h3_and_wan_contracts() {
    let h3 = overlap_profile_for(LatentGrid::H3);
    assert_eq!(
        h3,
        EngineOverlapProfile {
            default_overlap_frames: 22,
            min_overlap: 15,
            max_overlap: 24,
        }
    );
    assert!(is_valid_grid(h3.default_overlap_frames, LatentGrid::H3));
    assert_eq!(h3.clamp(10), 15);
    assert_eq!(h3.clamp(22), 22);
    assert_eq!(h3.clamp(30), 24);

    let wan = overlap_profile_for(LatentGrid::Wan);
    assert_eq!(
        wan,
        EngineOverlapProfile {
            default_overlap_frames: 17,
            min_overlap: 15,
            max_overlap: 24,
        }
    );
    assert!(is_valid_grid(wan.default_overlap_frames, LatentGrid::Wan));

    assert_eq!(overlap_profile_by_engine("h3"), h3);
    assert_eq!(overlap_profile_by_engine("H3-MiniMax"), h3);
    assert_eq!(overlap_profile_by_engine("wan"), wan);
    assert_eq!(overlap_profile_by_engine("Wan2.2-14B"), wan);
}
