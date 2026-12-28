use std::collections::BTreeMap;
use vcue_audio::lip_gate::{apply_silence_lip_gating, LipGateConfig, TimeInterval};
use vcue_audio::wav::WavAudio;
use vcue_check::{
    check_audio_silence_floor, check_canon_era1, check_four_view_gaze_pose,
    check_micro_segment_ripple, check_mouth_roi_silence_motion, check_roi_pixel_lock,
    check_seam_psnr, check_silence_lip_gating, evaluate_repeat_scores, evaluate_repeat_votes,
    evaluate_time_consecutive_runs, gate_is_clear, parse_check_record, rank_and_fold,
    severity_rank, validate_check_record, CanonEra1Input, CheckAxis, CheckRecord, CheckVerdict,
    FourViewGazeInput, GazePoseFrame, LipGateCheckInput, ReviewItem, RoiPixelLockInput,
    SeamPsnrInput, VotePolicy, ERA_NAME_KO, SCHEMA_CHECK_RECORD,
};
use vcue_model::{
    AssetBible, AudioCue, CanonicalAngle, CharacterAsset, ColorSpace, FootnotesConfig,
    GenesisDraftMeta, LatentGrid, MicroSegment, OneTakeRepair, PronounceConfig, ReadingItem,
    SayMode, SegmentStatus, StoryDoc, Timeline, ViewSheetRef, SCHEMA_ASSETS, SCHEMA_FOOTNOTES,
    SCHEMA_PRONOUNCE, SCHEMA_STORY, SCHEMA_TIMELINE,
};
use vcue_splice::laplacian::{composite_roi_laplacian, RoiMask};
use vcue_splice::seam::{blend_seam_overlap, RgbFrame};
use vcue_text::{BibleBook, BibleDoc};

fn sample_assets() -> AssetBible {
    AssetBible {
        schema: SCHEMA_ASSETS.to_string(),
        id: "assets_test".to_string(),
        meta: GenesisDraftMeta {
            book: "GEN".to_string(),
            chapter: 1,
            title_ko: "시험".to_string(),
            era_ko: ERA_NAME_KO.to_string(),
            canon_ko: "KRV".to_string(),
            canon_en: "WEB".to_string(),
            v3_source: None,
        },
        characters: vec![CharacterAsset {
            id: "chr_01".to_string(),
            name_ko: "인물".to_string(),
            name_en: "Person".to_string(),
            height_cm: 175.0,
            face_height_m: 0.19,
            shoulder_width_m: 0.45,
            color_rgb: [166, 139, 109],
            views: CanonicalAngle::ALL
                .iter()
                .map(|&angle| ViewSheetRef {
                    angle,
                    image_path: format!("views/{}.png", angle.as_str()),
                    sha256: None,
                    locked: true,
                })
                .collect(),
            stages: Vec::new(),
            voice_profile_id: None,
            traits: Vec::new(),
            forbid: Vec::new(),
        }],
        props: Vec::new(),
        places: Vec::new(),
        voices: Vec::new(),
        bgm_cues: Vec::new(),
    }
}

fn sample_segment(id: &str, start: u32, dur: u32, render: u32) -> MicroSegment {
    MicroSegment {
        id: id.to_string(),
        scene_id: "sc1".to_string(),
        shot_id: "sh1".to_string(),
        order: 0,
        start_frame: start,
        duration_frames: dur,
        render_frames: render,
        head_trim_frames: 9,
        grid: LatentGrid::H3,
        audio_cue_ids: Vec::new(),
        character_ids: vec!["chr_01".to_string()],
        active_views: vec![CanonicalAngle::Front0],
        color_space: ColorSpace::Bt709,
        png_ledger_dir: None,
        png_ledger: Vec::new(),
        must_review: false,
        status: SegmentStatus::Rendered,
        repairs: Vec::new(),
    }
}

#[test]
fn contract_two_axis_engine_time_never_drops_and_era_never_drops_yes() {
    // 1. Time axis: 12-frame defect at start/mid/end ALWAYS fails; 1-frame spike ALWAYS passes
    for &pos in &[0usize, 50, 108] {
        let mut flags = vec![false; 120];
        for b in flags.iter_mut().skip(pos).take(12) {
            *b = true;
        }
        let r = evaluate_time_consecutive_runs(&flags, None, 6, 3);
        assert_eq!(r.verdict, CheckVerdict::Fail);
        assert_eq!(r.longest_run, 12);
    }
    let mut spike = vec![false; 120];
    spike[60] = true;
    assert_eq!(
        evaluate_time_consecutive_runs(&spike, None, 6, 3).verdict,
        CheckVerdict::Pass
    );

    // 2. axis: time with non-empty dropped rejected on JSON deserialize & runtime validation
    let bad_json = r#"{"schema":"vcue.check/v1","id":"c1","rule":"seam_psnr","target_id":"s1","axis":"time","dropped":[1],"stat":"v","value":39.0,"verdict":"pass","tier":"T0"}"#;
    assert!(parse_check_record(bad_json).is_err());

    let mut rec = CheckRecord {
        schema: SCHEMA_CHECK_RECORD.to_string(),
        id: "c2".to_string(),
        rule: "seam_psnr".to_string(),
        target_id: "s1".to_string(),
        axis: CheckAxis::Time,
        dropped: vec![serde_json::json!(0)],
        stat: "v".to_string(),
        value: 39.0,
        verdict: CheckVerdict::Pass,
        show: None,
        tier: "T0".to_string(),
        detail: String::new(),
    };
    assert!(validate_check_record(&rec).is_err());
    rec.axis = CheckAxis::Repeat;
    assert!(validate_check_record(&rec).is_ok());

    // 3. Repeat axis >= 3 drops single worst outlier; era/exposure NEVER drops a yes vote
    let rep = evaluate_repeat_scores(&[0.96, 0.95, 0.30], true, 0.90, 0.80);
    assert_eq!(rep.dropped_index, Some(2));
    assert_eq!(rep.verdict, CheckVerdict::Pass);

    let era_vote = evaluate_repeat_votes(&[false, true, false], VotePolicy::NeverDropYesEscalateT2);
    assert!(era_vote.dropped.is_empty());
    assert!(era_vote.escalate_t2);
    assert_eq!(era_vote.tier, "T2");
    assert_ne!(era_vote.verdict, CheckVerdict::Pass);
}

#[test]
fn contract_all_six_assembly_failures_pass_and_fail() {
    let assets = sample_assets();
    let seg = sample_segment("seg_01", 0, 80, 90); // 90 = 17*5 + 5 (valid H3)

    // 1. 4-view gaze/pose: 8 consecutive opposite frames -> Fail
    let gaze_frames: Vec<GazePoseFrame> = (0..30)
        .map(|i| GazePoseFrame {
            frame: i,
            observed_dir: Some(if (10..18).contains(&i) { "right" } else { "left" }.to_string()),
            observed_angle_deg: Some(if (10..18).contains(&i) { 25.0 } else { -20.0 }),
        })
        .collect();
    let ck1 = check_four_view_gaze_pose(&FourViewGazeInput {
        check_id: "ck_f1".to_string(),
        segment: &seg,
        assets: &assets,
        expected_dir: "left".to_string(),
        expected_angle_deg: Some(-20.0),
        angle_tolerance_deg: Some(15.0),
        frames: &gaze_frames,
    });
    assert_eq!(ck1.verdict, CheckVerdict::Fail);

    // 2. Audio silence floor (WAV) & video mouth-ROI silence motion
    let sr = 16_000u32;
    let raw_audio = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples: vec![0.05_f32; sr as usize * 2], // 2s with constant noise
    };
    let spans = vec![TimeInterval {
        start_sec: 0.4,
        end_sec: 1.0,
        label: Some("speech".to_string()),
    }];
    let gated = apply_silence_lip_gating(&raw_audio, &spans, &LipGateConfig::default())
        .expect("apply lip gate");
    let ck2_ok = check_audio_silence_floor(&LipGateCheckInput {
        check_id: "ck_f2_ok".to_string(),
        target_id: "seg_01".to_string(),
        audio: &gated.gated_audio,
        silence_intervals: &gated.silence_intervals,
        fade_out_ms: 120.0,
        silence_clamped_flag: true,
    });
    assert_eq!(ck2_ok.verdict, CheckVerdict::Pass);
    assert_eq!(ck2_ok.rule, "audio_silence_floor");
    assert_eq!(ck2_ok.stat, "audio_silence_nonzero_ratio");
    assert_eq!(ck2_ok.value, 0.0);
    assert!(ck2_ok
        .detail
        .contains("video mouth ROI motion not measured"));

    // Legacy check_silence_lip_gating delegates to check_audio_silence_floor
    let ck2_alias = check_silence_lip_gating(&LipGateCheckInput {
        check_id: "ck_f2_alias".to_string(),
        target_id: "seg_01".to_string(),
        audio: &gated.gated_audio,
        silence_intervals: &gated.silence_intervals,
        fade_out_ms: 120.0,
        silence_clamped_flag: true,
    });
    assert_eq!(ck2_alias.rule, "audio_silence_floor");
    assert_eq!(ck2_alias.stat, "audio_silence_nonzero_ratio");
    assert_eq!(ck2_alias.verdict, CheckVerdict::Pass);

    let ck2_bad = check_audio_silence_floor(&LipGateCheckInput {
        check_id: "ck_f2_bad".to_string(),
        target_id: "seg_01".to_string(),
        audio: &raw_audio,
        silence_intervals: &gated.silence_intervals,
        fade_out_ms: 120.0,
        silence_clamped_flag: true,
    });
    assert_eq!(ck2_bad.verdict, CheckVerdict::Fail);
    assert_eq!(ck2_bad.rule, "audio_silence_floor");

    // Visual video mouth-ROI silence motion: empty -> Unmeasurable, movement -> Fail, still -> Pass
    let ck2_roi_empty = check_mouth_roi_silence_motion("ck_f2_roi_empty", "seg_01", &[], 1.5);
    assert_eq!(ck2_roi_empty.rule, "mouth_roi_silence_motion");
    assert_eq!(ck2_roi_empty.verdict, CheckVerdict::Unmeasurable);

    let ck2_roi_move =
        check_mouth_roi_silence_motion("ck_f2_roi_move", "seg_01", &[0.2, 0.4, 4.8, 0.3], 1.5);
    assert_eq!(ck2_roi_move.rule, "mouth_roi_silence_motion");
    assert_eq!(ck2_roi_move.verdict, CheckVerdict::Fail);
    assert!((ck2_roi_move.value - 4.8).abs() < 1e-9);

    let ck2_roi_still =
        check_mouth_roi_silence_motion("ck_f2_roi_still", "seg_01", &[0.1, 0.3, 0.4, 0.2], 1.5);
    assert_eq!(ck2_roi_still.rule, "mouth_roi_silence_motion");
    assert_eq!(ck2_roi_still.verdict, CheckVerdict::Pass);

    // 3. Micro-segment ripple integrity: contiguous valid grid -> Pass; gap -> Fail
    let mut seg2 = sample_segment("seg_02", 80, 60, 73); // 73 = 17*4 + 5
    seg2.order = 1;
    let mut tl = Timeline {
        schema: SCHEMA_TIMELINE.to_string(),
        id: "tl_01".to_string(),
        fps: 24,
        width: 1344,
        height: 768,
        color_space: ColorSpace::Bt709,
        audio_cues: vec![AudioCue {
            id: "ac_1".to_string(),
            speaker: "narrator".to_string(),
            text: "line".to_string(),
            tts_text: None,
            wav_path: None,
            start_ms: 0,
            end_ms: 2000,
            speech_spans_ms: vec![[100, 1800]],
            silence_clamped: true,
            fade_ms: 120,
        }],
        segments: vec![seg.clone(), seg2],
        bgm_cue_id: None,
    };
    assert_eq!(
        check_micro_segment_ripple("ck_f3_ok", &tl).record.verdict,
        CheckVerdict::Pass
    );
    tl.segments[1].start_frame = 85; // 5-frame ripple gap
    assert_eq!(
        check_micro_segment_ripple("ck_f3_bad", &tl).record.verdict,
        CheckVerdict::Fail
    );

    // 4. Seam PSNR >= 38 dB via vcue-splice blend_seam_overlap
    let out_tail: Vec<RgbFrame> = (0..16)
        .map(|_| RgbFrame::filled(32, 32, [120, 110, 100]))
        .collect();
    let in_head: Vec<RgbFrame> = (0..16)
        .map(|_| RgbFrame::filled(32, 32, [130, 118, 106]))
        .collect();
    let blend = blend_seam_overlap(&out_tail, &in_head, 16).expect("blend seam");
    let repair = OneTakeRepair {
        id: "rep_01".to_string(),
        segment_id: "seg_01".to_string(),
        prior_clean_frame: 20,
        prior_clean_png: "0020.png".to_string(),
        next_keyframe: 60,
        next_keyframe_png: "0060.png".to_string(),
        bridge_take: Some("tk_bridge".to_string()),
        splice_span: [20, 60],
        overlap_frames: 16,
        seam_psnr_db: Some(blend.verification.matched_boundary_psnr_db),
        roi_crop: None,
        reason: "fix artifact".to_string(),
    };
    let ck4_ok = check_seam_psnr(&SeamPsnrInput {
        check_id: "ck_f4_ok".to_string(),
        repair: &repair,
        verification: Some(&blend.verification),
        look_margin_db: None,
    });
    assert_eq!(ck4_ok.verdict, CheckVerdict::Pass);

    let mut bad_rep = repair.clone();
    bad_rep.seam_psnr_db = Some(32.5);
    let ck4_bad = check_seam_psnr(&SeamPsnrInput {
        check_id: "ck_f4_bad".to_string(),
        repair: &bad_rep,
        verification: None,
        look_margin_db: None,
    });
    assert_eq!(ck4_bad.verdict, CheckVerdict::Fail);

    // Full-overlap SeamVerification failure (e.g. motion divergence) MUST Fail even if frame 0 matched
    let mut bad_ver = blend.verification.clone();
    bad_ver.max_motion_divergence = 12.0;
    bad_ver.passed = false;
    let ck4_motion_bad = check_seam_psnr(&SeamPsnrInput {
        check_id: "ck_f4_motion_bad".to_string(),
        repair: &repair,
        verification: Some(&bad_ver),
        look_margin_db: None,
    });
    assert_eq!(ck4_motion_bad.verdict, CheckVerdict::Fail);

    // 5. ROI crop bit-exact mask == 0 pixel-lock via vcue-splice composite_roi_laplacian
    let base = RgbFrame::filled(32, 32, [100, 100, 100]);
    let patch = RgbFrame::filled(32, 32, [180, 140, 110]);
    let mut alpha = vec![0u8; 32 * 32];
    for y in 12..20 {
        for x in 12..20 {
            alpha[y * 32 + x] = 255;
        }
    }
    let mask = RoiMask::new(32, 32, alpha).expect("mask");
    let comp = composite_roi_laplacian(&base, &patch, &mask, 3).expect("composite");
    let (ck5_ok, rep5_ok) = check_roi_pixel_lock(&RoiPixelLockInput {
        check_id: "ck_f5_ok".to_string(),
        target_id: "seg_01".to_string(),
        base: &base,
        composited: &comp.frame,
        mask: &mask,
        donut_ring_pixels: comp.report.donut_ring_pixels,
        donut_gain_bias: comp.report.donut_gain_bias,
    })
    .expect("verify pixel lock");
    assert_eq!(ck5_ok.verdict, CheckVerdict::Pass);
    assert_eq!(rep5_ok.locked_changed_pixels, 0);

    // Corrupt a masked-out pixel -> pixel-lock MUST Fail
    let mut broken = comp.frame.clone();
    broken.set_rgb(0, 0, [255, 0, 0]);
    let (ck5_bad, rep5_bad) = check_roi_pixel_lock(&RoiPixelLockInput {
        check_id: "ck_f5_bad".to_string(),
        target_id: "seg_01".to_string(),
        base: &base,
        composited: &broken,
        mask: &mask,
        donut_ring_pixels: comp.report.donut_ring_pixels,
        donut_gain_bias: comp.report.donut_gain_bias,
    })
    .expect("verify broken pixel lock");
    assert_eq!(ck5_bad.verdict, CheckVerdict::Fail);
    assert_eq!(rep5_bad.locked_changed_pixels, 1);

    // 6. Canon scripture & Era 1 lint via vcue-text
    let mut ch = BTreeMap::new();
    ch.insert("1".to_string(), "태초에 하나님이 천지를 창조하시니라".to_string());
    let mut chs = BTreeMap::new();
    chs.insert("1".to_string(), ch);
    let krv = BibleDoc {
        translation: "KRV".to_string(),
        books: vec![BibleBook {
            id: "GEN".to_string(),
            name: "Genesis".to_string(),
            chapters: chs,
        }],
    };
    let story = StoryDoc {
        schema: SCHEMA_STORY.to_string(),
        id: "st_1".to_string(),
        book: "GEN".to_string(),
        chapter: 1,
        title_ko: "창세기".to_string(),
        era_ko: ERA_NAME_KO.to_string(),
        en_overrides: Vec::new(),
        reading: vec![ReadingItem {
            id: "1:1".to_string(),
            verse: "1:1".to_string(),
            speaker: "narrator".to_string(),
            text: "태초에 하나님이 천지를 창조하시니라".to_string(),
            text_en: "In the beginning God created the heavens and the earth.".to_string(),
            say: SayMode::Voice,
            subtitle_only_because: None,
            tts_text: None,
            tts_changes: Vec::new(),
        }],
        adapted: Vec::new(),
    };
    let fn_cfg = FootnotesConfig {
        schema: SCHEMA_FOOTNOTES.to_string(),
        translation: "KRV".to_string(),
        rules: Vec::new(),
    };
    let pr_cfg = PronounceConfig {
        schema: SCHEMA_PRONOUNCE.to_string(),
        language: "ko".to_string(),
        entries: Vec::new(),
    };

    let ck6_ok = check_canon_era1(&CanonEra1Input {
        check_id: "ck_f6_ok".to_string(),
        target_id: "st_1".to_string(),
        story: &story,
        krv_doc: &krv,
        web_doc: None,
        footnotes: &fn_cfg,
        pronounce: &pr_cfg,
        extra_prompts: &["reed-covered pit house with reed roof".to_string()],
    });
    assert_eq!(ck6_ok.record.verdict, CheckVerdict::Pass);

    let ck6_bad = check_canon_era1(&CanonEra1Input {
        check_id: "ck_f6_bad".to_string(),
        target_id: "st_1".to_string(),
        story: &story,
        krv_doc: &krv,
        web_doc: None,
        footnotes: &fn_cfg,
        pronounce: &pr_cfg,
        extra_prompts: &["초가 thatch no glass".to_string()],
    });
    assert_eq!(ck6_bad.record.verdict, CheckVerdict::Fail);
}

#[test]
fn contract_severity_ranking_must_review_non_folding_and_gate() {
    assert_eq!(severity_rank("canon.era1"), 1);
    assert_eq!(severity_rank("era.exposure"), 1);
    assert_eq!(severity_rank("era"), 2);
    assert_eq!(severity_rank("seam_psnr"), 3);
    assert_eq!(severity_rank("roi_pixel_lock"), 3);
    assert_eq!(severity_rank("silence_lip_gating"), 4);
    assert_eq!(severity_rank("audio_silence_floor"), 4);
    assert_eq!(severity_rank("mouth_roi_silence_motion"), 4);
    assert_eq!(severity_rank("ripple_integrity"), 5);
    assert_eq!(severity_rank("four_view_gaze_pose"), 6);

    let mk = |id: &str, rule: &str, must_rev: bool| {
        ReviewItem::open(
            CheckRecord {
                schema: SCHEMA_CHECK_RECORD.to_string(),
                id: id.to_string(),
                rule: rule.to_string(),
                target_id: "seg_01".to_string(),
                axis: CheckAxis::Time,
                dropped: Vec::new(),
                stat: "v".to_string(),
                value: 1.0,
                verdict: CheckVerdict::Fail,
                show: None,
                tier: "T0".to_string(),
                detail: String::new(),
            },
            must_rev,
        )
    };

    let mut items = vec![
        mk("r1", "four_view_gaze_pose", false),
        mk("r2", "ripple_integrity", false),
        mk("r3", "silence_lip_gating", false),
        mk("r4", "seam_psnr", false),
        mk("r5", "era", false),
        mk("r6", "canon.era1", false),
        mk("m1", "four_view_gaze_pose", true),
        mk("m2", "seam_psnr", true),
    ];

    let q = rank_and_fold(&items, 5);
    assert_eq!(q.must_review_items.len(), 2);
    assert_eq!(q.visible_regular_items.len(), 5);
    assert_eq!(q.folded_items.len(), 1);
    assert_eq!(q.visible_regular_items[0].record.rule, "canon.era1");
    assert!(!gate_is_clear(&items));

    for it in &mut items {
        it.closed_reason = Some("resolved".to_string());
    }
    assert!(gate_is_clear(&items));
}
