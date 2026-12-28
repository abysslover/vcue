use serde_json::json;
use std::fs;
use std::path::PathBuf;
use vcue_audio::read_wav_file;
use vcue_core::v4_sample::{SAMPLE_SHOT1_ID, SAMPLE_SHOT2_ID};
use vcue_core::{
    adopt_repair_candidate, create_gen09_sample_project, create_repair_and_splice_candidate,
    dispatch, export_v4_chapter, load_v4_workspace, mark_seam_reviewed, redo_v4,
    save_v4_workspace, undo_v4, DispatchOptions,
};
use vcue_model::{
    sha256_file, FileRef, RepairAfter, StaleStatus, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};
use vcue_splice::MIN_SEAM_PSNR_DB;

fn audit_dir(case: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("v4_e2e_audit").join(case);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create v4_e2e_audit dir under TMPDIR");
    dir
}

#[test]
fn v4_full_audit_repair_seam_gate_restart_undo_and_export() {
    let dir = audit_dir("full_audit");

    // 1. Generate real CPU-only Genesis Ch09 sample project (real MP4 + WAV + 4-view PNGs)
    let sample = create_gen09_sample_project(&dir).expect("create_gen09_sample_project");
    assert_eq!(sample.shot_count, 2);
    assert_eq!(sample.take_count, 2);
    assert_eq!(sample.candidate_files.len(), 4);
    assert!(sample.project_path.is_file());
    assert!(sample.history_path.is_file());
    for cf in &sample.candidate_files {
        assert!(cf.is_file(), "missing candidate asset {}", cf.display());
    }

    let (mut project, mut history) = load_v4_workspace(&dir).expect("load_v4_workspace");
    let orig_base_take = project
        .take("take_shot2_base")
        .expect("take_shot2_base must exist")
        .clone();
    assert_eq!(orig_base_take.frame_count, 120);

    // Initial dynamic stale check: Shot 1 Fresh (Generated + matching Recipe), Shot 2 Indeterminate (Imported)
    let init_impact = project.compute_change_impact();
    assert_eq!(
        init_impact.shot_statuses.get(SAMPLE_SHOT1_ID),
        Some(&StaleStatus::Fresh)
    );
    assert_eq!(
        init_impact.shot_statuses.get(SAMPLE_SHOT2_ID),
        Some(&StaleStatus::Indeterminate)
    );
    assert!(init_impact.summary_ko.contains("판단 불가"));

    // 2. Create KeepAfter repair on Shot 2 [36, 84), before=24, after=KeepAfter{96} with H3 (22f overlap)
    let cand_a = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "뒷걸음 동작 자연스럽게 이어 붙이기 (후보 A)",
        "media/candidates/cand_bridge_good_a.mp4",
        "H3",
        false,
    )
    .expect("splice cand_bridge_good_a.mp4 must succeed");

    assert_eq!(cand_a.out_frame_count, 120);
    assert!(
        cand_a.ledger_png_count < 120,
        "repair ledger must be span-only (< 120), got {}",
        cand_a.ledger_png_count
    );
    assert_eq!(cand_a.entry_seam.overlap_frames, 22);
    assert!(cand_a.entry_seam.passed);
    assert!(cand_a.entry_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    let exit_a = cand_a
        .exit_seam
        .as_ref()
        .expect("KeepAfter must verify exit seam");
    assert_eq!(exit_a.overlap_frames, 22);
    assert!(exit_a.passed);
    assert!(exit_a.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);

    // Also verify warm-shifted candidate B passes >= 38 dB on both seams via RGB Gain/Bias
    let cand_b = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "따뜻한 색감 후보 (Gain/Bias 자동 보정)",
        "media/candidates/cand_bridge_good_b.mp4",
        "H3",
        false,
    )
    .expect("splice cand_bridge_good_b.mp4 must pass via Gain/Bias");
    assert_eq!(cand_b.repair_id, cand_a.repair_id);
    assert!(cand_b.entry_seam.passed);
    assert!(cand_b.entry_seam.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);
    let exit_b = cand_b.exit_seam.as_ref().expect("exit seam for cand_b");
    assert!(exit_b.passed);
    assert!(exit_b.min_overlap_psnr_db >= MIN_SEAM_PSNR_DB);

    // Verify intentionally defective opposite-motion bridge is rejected strictly and flagged when allowed
    let strict_bad = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "불량 후보 (엄격 거부 검증)",
        "media/candidates/cand_bridge_bad_opposite.mp4",
        "H3",
        false,
    );
    assert!(
        strict_bad.is_err(),
        "defective opposite-motion bridge must be rejected when allow_failed_seam=false"
    );

    let cmp_bad = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [36, 84],
        24,
        RepairAfter::KeepAfter { frame: 96 },
        "불량 후보 (비교용 FAIL 배지)",
        "media/candidates/cand_bridge_bad_opposite.mp4",
        "H3",
        true,
    )
    .expect("allow_failed_seam=true must still build MP4 for honest FAIL comparison");
    assert!(!cmp_bad.entry_seam.passed);

    // 3. Attempting adopt BEFORE reviewing both seams MUST BE REJECTED
    let reject_none = adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &cand_a.repair_id,
        &cand_a.candidate_take_id,
        true,
    );
    assert!(
        reject_none.is_err(),
        "adopt before reviewing seams must fail"
    );

    // 4. Mark before seam reviewed -> STILL REJECTED; mark after seam reviewed -> SUCCEEDS!
    let p1 = mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &cand_a.repair_id,
        &cand_a.candidate_take_id,
        false,
    )
    .expect("mark before seam reviewed");
    assert!(p1.before_checked && !p1.after_checked);

    let reject_only_before = adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &cand_a.repair_id,
        &cand_a.candidate_take_id,
        true,
    );
    assert!(
        reject_only_before.is_err(),
        "KeepAfter adopt with only before seam checked must still fail"
    );

    let p2 = mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &cand_a.repair_id,
        &cand_a.candidate_take_id,
        true,
    )
    .expect("mark after seam reviewed");
    assert!(p2.both_checked());

    adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &cand_a.repair_id,
        &cand_a.candidate_take_id,
        true,
    )
    .expect("adopt after both seams checked must succeed");

    assert_eq!(
        project.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.as_deref(),
        Some(cand_a.candidate_take_id.as_str())
    );
    assert_eq!(
        project.shot(SAMPLE_SHOT2_ID).unwrap().approved_take_id.as_deref(),
        Some(cand_a.candidate_take_id.as_str())
    );
    // Original base take must remain 100% immutable
    assert_eq!(project.take("take_shot2_base"), Some(&orig_base_take));

    // 5. Simulate FULL APP RESTART: drop in-memory state and reload freshly from disk
    drop(project);
    drop(history);
    let (mut reloaded_project, mut reloaded_history) =
        load_v4_workspace(&dir).expect("reload workspace after simulated restart");
    assert_eq!(
        reloaded_project
            .shot(SAMPLE_SHOT2_ID)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(cand_a.candidate_take_id.as_str())
    );
    assert!(
        !reloaded_history.undo_stack.is_empty(),
        "undo_stack must survive full app restart"
    );

    // 6. Undo AFTER restart -> reverts Shot 2 back to original base take!
    let undone_label = undo_v4(&dir, &mut reloaded_project, &mut reloaded_history)
        .expect("undo_v4 after restart must succeed");
    assert!(undone_label.contains("후보 채택"));
    assert_eq!(
        reloaded_project
            .shot(SAMPLE_SHOT2_ID)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some("take_shot2_base")
    );
    assert_eq!(
        reloaded_project
            .shot(SAMPLE_SHOT2_ID)
            .unwrap()
            .approved_take_id,
        None
    );

    // 7. Redo to restore adopted state, then export full chapter MP4 + verify probed frame count & quiet peak
    let redone_label = redo_v4(&dir, &mut reloaded_project, &mut reloaded_history)
        .expect("redo_v4 must restore adopted candidate");
    assert!(redone_label.contains("후보 채택"));
    assert_eq!(
        reloaded_project
            .shot(SAMPLE_SHOT2_ID)
            .unwrap()
            .selected_take_id
            .as_deref(),
        Some(cand_a.candidate_take_id.as_str())
    );

    let out_mp4 = dir.join("exports/gen09_sample_final.mp4");
    let export_rep =
        export_v4_chapter(&dir, &reloaded_project, &out_mp4).expect("export_v4_chapter");
    assert!(export_rep.output_mp4.is_file());
    assert!(fs::metadata(&export_rep.output_mp4).unwrap().len() > 0);
    assert!(export_rep.master_wav.is_file());
    assert_eq!(export_rep.total_frames, 96 + 120);
    assert!(
        (export_rep.probed_frames as i64 - export_rep.total_frames as i64).abs() <= 1,
        "expected {} (+/-1), probed {}",
        export_rep.total_frames,
        export_rep.probed_frames
    );
    assert!(
        export_rep.unapproved_shots.is_empty(),
        "both shots should be approved, got {:?}",
        export_rep.unapproved_shots
    );
    assert_eq!(
        export_rep.shot_take_ids,
        vec![
            (SAMPLE_SHOT1_ID.to_string(), "take_shot1_base".to_string()),
            (SAMPLE_SHOT2_ID.to_string(), cand_a.candidate_take_id.clone()),
        ]
    );

    // Verify Shot 1 has audible voice+BGM and Shot 2 (quiet peak) is strictly silent in export_master.wav!
    let master = read_wav_file(&export_rep.master_wav).expect("read export_master.wav");
    let mono = master.to_mono_f64();
    let sr = master.sample_rate as usize;
    let shot1_peak = mono[sr..(3 * sr)]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f64, f64::max);
    let shot2_peak = mono[(4 * sr + sr / 4)..(8 * sr)]
        .iter()
        .map(|s| s.abs())
        .fold(0.0_f64, f64::max);
    assert!(shot1_peak > 0.05, "Shot 1 must have voice+BGM audio, peak={shot1_peak}");
    assert!(
        shot2_peak < 1e-4,
        "Shot 2 quiet peak must be silent (no BGM/lines), peak={shot2_peak}"
    );

    println!(
        "[V4 E2E AUDIT] cand_a entry={:.2}dB exit={:.2}dB ledger={}f | cand_b(warm) entry={:.2}dB exit={:.2}dB | export={}/{}f | shot1_peak={:.3} shot2_peak={:.6}",
        cand_a.entry_seam.min_overlap_psnr_db,
        exit_a.min_overlap_psnr_db,
        cand_a.ledger_png_count,
        cand_b.entry_seam.min_overlap_psnr_db,
        exit_b.min_overlap_psnr_db,
        export_rep.probed_frames,
        export_rep.total_frames,
        shot1_peak,
        shot2_peak
    );
}

#[test]
fn v4_regenerate_to_cut_locked_sheet_fork_and_dynamic_stale_impact() {
    let dir = audit_dir("regen_sheet_stale");
    create_gen09_sample_project(&dir).expect("create sample project");
    let (mut project, mut history) = load_v4_workspace(&dir).expect("load workspace");

    // 1. RegenerateToCut branch (entry seam only, Wan 17f overlap)
    let keyframe_rel = "media/candidates/keyframe_regen_to_cut.png";
    let keyframe_ref = FileRef {
        path: keyframe_rel.to_string(),
        sha256: sha256_file(&dir.join(keyframe_rel)).expect("sha256 keyframe"),
    };
    let regen = create_repair_and_splice_candidate(
        &dir,
        &mut project,
        &mut history,
        SAMPLE_SHOT2_ID,
        [48, 120],
        24,
        RepairAfter::RegenerateToCut {
            keyframe: keyframe_ref,
        },
        "끝까지 재생성 (Wan 17f overlap)",
        "media/candidates/cand_bridge_good_a.mp4",
        "Wan",
        false,
    )
    .expect("RegenerateToCut splice must succeed");

    assert_eq!(regen.out_frame_count, 120);
    assert_eq!(regen.entry_seam.overlap_frames, 17);
    assert!(regen.entry_seam.passed);
    assert!(regen.exit_seam.is_none());
    assert!(regen.ledger_png_count < 120);

    // Reject adopt before entry seam reviewed
    assert!(adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &regen.repair_id,
        &regen.candidate_take_id,
        false
    )
    .is_err());

    // Review ONLY before seam -> RegenerateToCut adopts cleanly without needing after seam!
    mark_seam_reviewed(
        &dir,
        &project,
        &mut history,
        &regen.repair_id,
        &regen.candidate_take_id,
        false,
    )
    .expect("mark before seam");
    adopt_repair_candidate(
        &dir,
        &mut project,
        &mut history,
        &regen.repair_id,
        &regen.candidate_take_id,
        false,
    )
    .expect("RegenerateToCut adopt must succeed after before seam check");

    assert_eq!(
        project.shot(SAMPLE_SHOT2_ID).unwrap().selected_take_id.as_deref(),
        Some(regen.candidate_take_id.as_str())
    );

    // 2. Locked Sheet edit forks new Sheet.id while preserving old Sheet & Shot 1 approved_take_id
    let old_shem = project.sheet("sheet_shem_era1").unwrap().clone();
    assert!(old_shem.locked);
    let mut updated_views = old_shem.views.clone();
    // Simulate regenerated front view hash on the forked sheet
    updated_views.front = Some(FileRef {
        path: "sheets/shem_front.png".to_string(),
        sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
    });
    let forked_id = project
        .update_sheet_preserving_locked(
            "sheet_shem_era1",
            updated_views,
            old_shem.forbid.clone(),
            Some("크림 생삼베 겉옷 (어깨 주름 보강)".to_string()),
        )
        .expect("fork locked sheet");
    assert_eq!(forked_id, "sheet_shem_era1_v2");
    // Original locked sheet stays untouched
    assert_eq!(project.sheet("sheet_shem_era1"), Some(&old_shem));
    // Shot 1 approved_take_id is preserved (never deleted)
    assert_eq!(
        project.shot(SAMPLE_SHOT1_ID).unwrap().approved_take_id.as_deref(),
        Some("take_shot1_base")
    );

    // Dynamic impact must immediately flag Shot 1 as NeedsRefresh ("갱신 필요")!
    let impact_after_sheet = project.compute_change_impact();
    assert!(matches!(
        impact_after_sheet.shot_statuses.get(SAMPLE_SHOT1_ID),
        Some(StaleStatus::NeedsRefresh { .. })
    ));
    assert!(impact_after_sheet.summary_ko.contains("갱신 필요"));

    // 3. Also test line_god_01.audio change triggering NeedsRefresh independently on a fresh load
    let (mut fresh_proj, _) = load_v4_workspace(&dir).expect("reload fresh project");
    assert_eq!(
        fresh_proj.compute_change_impact().shot_statuses.get(SAMPLE_SHOT1_ID),
        Some(&StaleStatus::Fresh)
    );
    fresh_proj.line_mut("line_god_01").unwrap().audio = Some(FileRef {
        path: "audio/line_god_01.wav".to_string(),
        sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
    });
    let impact_after_line = fresh_proj.compute_change_impact();
    assert!(matches!(
        impact_after_line.shot_statuses.get(SAMPLE_SHOT1_ID),
        Some(StaleStatus::NeedsRefresh { .. })
    ));
    assert!(impact_after_line.summary_ko.contains("갱신 필요"));

    // 4. Persist forked project cleanly, then verify corrupt history fails load without overwriting
    save_v4_workspace(&dir, &project, &history).expect("save forked workspace");
    let corrupt_payload = "{ not valid json !!!";
    fs::write(dir.join(HISTORY_V4_FILENAME), corrupt_payload).expect("corrupt history file");
    assert!(load_v4_workspace(&dir).is_err());
    assert_eq!(
        fs::read_to_string(dir.join(HISTORY_V4_FILENAME)).unwrap(),
        corrupt_payload,
        "load_v4_workspace must NEVER overwrite corrupt files"
    );
    assert!(dir.join(PROJECT_V4_FILENAME).is_file());
}

#[test]
fn v4_cli_init_sample_status_and_export_commands() {
    let dir = audit_dir("cli_v4");
    let opts = DispatchOptions {
        json: true,
        dry_run: false,
        root: Some(dir.clone()),
    };

    let init = dispatch(
        "init-sample",
        &json!({"out": dir.to_string_lossy()}),
        &opts,
    );
    assert!(init.ok, "init-sample failed: {}", init.human_text);
    assert_eq!(init.data["report"]["shot_count"], 2);

    let st = dispatch("v4-status", &json!({}), &opts);
    assert!(st.ok, "v4-status failed: {}", st.human_text);
    assert_eq!(st.data["shot_count"], 2);
    assert_eq!(st.data["total_frames"], 216);
    assert_eq!(st.data["undo_depth"], 0);
    assert_eq!(st.data["unapproved_shots"], json!([SAMPLE_SHOT2_ID]));

    let out_mp4 = dir.join("cli_exported.mp4");
    let exp = dispatch(
        "v4-export",
        &json!({"out": out_mp4.to_string_lossy()}),
        &opts,
    );
    assert!(exp.ok, "v4-export failed: {}", exp.human_text);
    assert!(out_mp4.is_file());
    assert_eq!(exp.data["report"]["total_frames"], 216);
    assert_eq!(exp.data["report"]["unapproved_shots"], json!([SAMPLE_SHOT2_ID]));
}

#[test]
fn v3_planned_shot_duration_preserved_and_export_follows_selected_take_span() {
    use vcue_core::{export_v4_chapter_with_mode, ExportMode};
    use vcue_model::{Chapter, ProjectV4, QualityTier, Shot, Take, TakeOrigin, SCHEMA_PROJECT_V4};
    use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

    let dir = audit_dir("v3_take_span_export");
    let takes_dir = dir.join("media/takes");
    fs::create_dir_all(&takes_dir).expect("create takes dir");

    let mk_take = |id: &str, shot_id: &str, frames: u32, seed: u64| -> Take {
        let rel = format!("media/takes/{id}.mp4");
        let abs = dir.join(&rel);
        let spec = SynthVisualSpec::new(160, 90, 24, frames, seed, SynthTierStyle::Standard, id);
        synthesize_shot_mp4(&abs, &spec).expect("synth take mp4");
        Take {
            id: id.to_string(),
            shot_id: shot_id.to_string(),
            origin: TakeOrigin::Imported,
            video: FileRef::from_file(&abs, rel).expect("hash take"),
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: Some(QualityTier::Standard),
            first_frame_sha256: None,
        }
    };

    let t_158 = mk_take("take_s1_158f", "s1", 158, 11);
    let t_175 = mk_take("take_s1_175f", "s1", 175, 22);
    let t_250 = mk_take("take_s1_250f", "s1", 250, 33);
    let t_s2 = mk_take("take_s2_48f", "s2", 48, 44);

    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_v3".to_string(),
            title: "V3 Duration Regression".to_string(),
            fps: 24,
            width: 160,
            height: 90,
            shot_ids: vec!["s1".to_string(), "s2".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "Shot 1 Planned 209f".to_string(),
                direction: "Keep planned 209f".to_string(),
                duration_frames: 209,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("take_s1_158f".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "Shot 2 Planned 48f".to_string(),
                direction: "Matching 48f".to_string(),
                duration_frames: 48,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("take_s2_48f".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![t_158, t_175, t_250, t_s2],
        repairs: Vec::new(),
        sheets: Vec::new(),
        sets: Vec::new(),
    };

    // 1. Shorter 158f take on 209f planned shot -> exports 158 + 48 = 206f cleanly
    let rep1 = export_v4_chapter_with_mode(
        &dir,
        &project,
        &dir.join("exports/v3_158.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("export with 158f take must succeed");
    assert!(rep1.verified_ok);
    assert_eq!(rep1.total_frames, 158 + 48);
    assert_eq!(rep1.probed_frames, 158 + 48);
    assert!(!rep1.duration_warnings.is_empty());
    assert_eq!(project.shot("s1").unwrap().duration_frames, 209);

    // 2. Switch to 175f take -> exports 175 + 48 = 223f cleanly
    project.shot_mut("s1").unwrap().selected_take_id = Some("take_s1_175f".to_string());
    let rep2 = export_v4_chapter_with_mode(
        &dir,
        &project,
        &dir.join("exports/v3_175.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("export with 175f take must succeed");
    assert!(rep2.verified_ok);
    assert_eq!(rep2.total_frames, 175 + 48);
    assert_eq!(rep2.probed_frames, 175 + 48);

    // 3. Re-select 158f take -> still exports 158 + 48 = 206f cleanly
    project.shot_mut("s1").unwrap().selected_take_id = Some("take_s1_158f".to_string());
    let rep3 = export_v4_chapter_with_mode(
        &dir,
        &project,
        &dir.join("exports/v3_158_again.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("re-selected 158f take export must succeed");
    assert!(rep3.verified_ok);
    assert_eq!(rep3.total_frames, 158 + 48);
    assert_eq!(rep3.probed_frames, 158 + 48);

    // 4. Longer 250f take on 209f planned shot -> trims to planned 209f (209 + 48 = 257f)
    project.shot_mut("s1").unwrap().selected_take_id = Some("take_s1_250f".to_string());
    let rep4 = export_v4_chapter_with_mode(
        &dir,
        &project,
        &dir.join("exports/v3_250.mp4"),
        ExportMode::DraftPreview,
        None,
    )
    .expect("longer 250f take export must succeed");
    assert!(rep4.verified_ok);
    assert_eq!(rep4.total_frames, 209 + 48);
    assert_eq!(rep4.probed_frames, 209 + 48);
    assert_eq!(project.shot("s1").unwrap().duration_frames, 209);
}
