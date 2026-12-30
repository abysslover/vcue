//! Strict `assert!`-enforced R12 P1/P2 concurrency & 3-way merge regression tests:
//! - `r12_p1_run_stage_repair_bridge_preserves_concurrent_edits_and_takes`:
//!   Overlapping `run_stage(VideoRepairBridge)` (multi-repair sequential execution) + concurrent
//!   external shot/line edits + concurrent `import_take_for_shot`, asserting genuine wall-clock
//!   overlap and zero loss of repair candidates, edits, or external takes.
//! - `r12_p2_external_added_lines_assignments_collisions_and_deletions`:
//!   External new line + `shot.lines` assignment, same-ID independent creation collision, and
//!   explicit deletion in both directions (local delete never resurrected; untouched disk delete
//!   honored).
//! - `r12_p3_external_added_shots_shot_ids_takes_collisions_and_deletions`:
//!   External new shot + `chapter.shot_ids` placement + new take on new shot, same-ID shot & take
//!   collision, and explicit deletion in both directions (including edited-shot protection).
//! - `r12_p7_import_voice_records_start_time_text_hash_on_concurrent_edit`:
//!   Concurrent dialogue text modification during `import_voice_for_line` records the start-time
//!   text SHA-256 so `line.is_audio_stale_for_text()` honestly returns `true`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::v4_sample::*;
use vcue_core::*;
use vcue_job::{ModelBackendKind, ModelStage};
use vcue_model::*;
use vcue_splice::{synthesize_shot_mp4, SynthTierStyle, SynthVisualSpec};

fn temp_ws(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(1);
    let d = crate::base_temp_dir().join(format!(
        "vcue_r12_merge_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp ws");
    d
}

fn synth_mp4(path: &Path, frames: u32, seed: u64, label: &str) {
    synthesize_shot_mp4(
        path,
        &SynthVisualSpec::new(
            SAMPLE_WIDTH,
            SAMPLE_HEIGHT,
            SAMPLE_FPS,
            frames,
            seed,
            SynthTierStyle::Draft,
            label.to_string(),
        ),
    )
    .expect("synthesize mp4");
}

fn make_wav(path: &Path, samples_count: usize, amp: f32) {
    let mut samples = Vec::with_capacity(samples_count);
    for i in 0..samples_count {
        let t = (i as f32) / 48_000.0;
        samples.push((t * 440.0 * std::f32::consts::TAU).sin() * amp);
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: 48_000,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
}

#[test]
fn r12_p1_run_stage_repair_bridge_preserves_concurrent_edits_and_takes() {
    let ws = temp_ws("p1_repair");
    create_gen09_sample_project(&ws).expect("seed sample project");

    // Seed TWO unchosen repairs (one on shot1, one on shot2) to exercise multi-repair
    // sequential base_project/base_sha refresh as well as overlap with external writers.
    let (mut proj, hist) = load_v4_workspace(&ws).expect("load ws");
    let shot1_base_take = proj
        .shot(SAMPLE_SHOT1_ID)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot1 base take");
    let shot2_base_take = proj
        .shot(SAMPLE_SHOT2_ID)
        .and_then(|s| s.selected_take_id.clone())
        .expect("shot2 base take");

    // Add a 3rd shot so concurrent take import + title edit target an active shot while
    // run_stage repairs BOTH shot 1 and shot 2 sequentially.
    let shot3_id = "gen09.r12.shot3";
    proj.shots.push(Shot {
        id: shot3_id.to_string(),
        title: "Initial shot 3 title".to_string(),
        direction: "steady camera".to_string(),
        duration_frames: 96,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: None,
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    });
    proj.chapter.shot_ids.push(shot3_id.to_string());

    proj.repairs.push(Repair {
        id: "rep_r12_shot1".to_string(),
        base_take_id: shot1_base_take,
        defect: [30, 60],
        before_frame: 20,
        after: RepairAfter::KeepAfter { frame: 72 },
        instruction: "fix seam on shot 1".to_string(),
        candidate_take_ids: Vec::new(),
        chosen_take_id: None,
    });
    proj.repairs.push(Repair {
        id: "rep_r12_shot2".to_string(),
        base_take_id: shot2_base_take,
        defect: [36, 84],
        before_frame: 24,
        after: RepairAfter::KeepAfter { frame: 96 },
        instruction: "fix seam on shot 2".to_string(),
        candidate_take_ids: Vec::new(),
        chosen_take_id: None,
    });
    save_v4_workspace_pair(&ws, &proj, &hist).expect("save seeded repairs");

    let ext_mp4 = ws.join("ext_import_shot3.mp4");
    synth_mp4(&ext_mp4, 96, 777, "r12_ext_take");

    let ws_bg = ws.clone();
    let ext_mp4_bg = ext_mp4.clone();
    let stage_start = Instant::now();

    let ext_handle = thread::spawn(move || {
        // Wait briefly so repair bridge synthesis / ffmpeg splice is actively in flight.
        thread::sleep(Duration::from_millis(120));
        let ext_start = Instant::now();

        let base_sha = workspace_project_sha256(&ws_bg);
        let (mut p, mut h) = load_v4_workspace(&ws_bg).expect("ext load");
        let base_p = p.clone();
        if let Some(s3) = p.shot_mut(shot3_id) {
            s3.title = "R12 concurrent edit title".to_string();
        }
        if let Some(l0) = p.lines.first_mut() {
            l0.text = "R12 concurrent dialogue edit".to_string();
        }
        save_v4_workspace_pair_merging_disk(
            &ws_bg,
            Some(&base_p),
            base_sha.as_deref(),
            &mut p,
            &mut h,
        )
        .expect("ext edit save");

        let imp = import_take_for_shot(&ws_bg, shot3_id, &ext_mp4_bg, true)
            .expect("ext import_take_for_shot");
        let ext_end = Instant::now();
        (ext_start, ext_end, imp.take_id)
    });

    let report = run_stage(
        &ws,
        &StageRunRequest {
            stage: ModelStage::VideoRepairBridge,
            backend_override: Some(ModelBackendKind::MockSynthetic),
            tier_override: None,
            shot_id: None,
            max_items: None,
        },
    )
    .expect("run_stage VideoRepairBridge");
    let stage_end = Instant::now();

    let (ext_start, ext_end, ext_take_id) = ext_handle.join().expect("ext thread join");

    // Strict proof that external writes overlapped in wall-clock time with run_stage!
    assert!(
        ext_start < stage_end && stage_start < ext_end,
        "expected genuine overlap between run_stage and external edits/import"
    );
    assert_eq!(report.executed_count, 2, "both repairs must execute");

    let (final_proj, _) = load_v4_workspace(&ws).expect("reload final project");
    final_proj.validate().expect("final project valid");

    // 1. Both repair candidates preserved
    let r1 = final_proj.repair("rep_r12_shot1").expect("rep 1 exists");
    let r2 = final_proj.repair("rep_r12_shot2").expect("rep 2 exists");
    assert_eq!(r1.candidate_take_ids.len(), 1, "rep 1 candidate preserved");
    assert_eq!(r2.candidate_take_ids.len(), 1, "rep 2 candidate preserved");
    assert!(final_proj.take(&r1.candidate_take_ids[0]).is_some());
    assert!(final_proj.take(&r2.candidate_take_ids[0]).is_some());

    // 2. Concurrent user edits preserved
    assert_eq!(
        final_proj.shot(shot3_id).unwrap().title,
        "R12 concurrent edit title"
    );
    assert_eq!(
        final_proj.lines[0].text,
        "R12 concurrent dialogue edit"
    );

    // 3. Concurrent imported take preserved and selected on shot3
    assert!(
        final_proj.take(&ext_take_id).is_some(),
        "externally imported take '{ext_take_id}' must survive repair stage"
    );
    assert_eq!(
        final_proj.shot(shot3_id).unwrap().selected_take_id.as_deref(),
        Some(ext_take_id.as_str())
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r12_p2_external_added_lines_assignments_collisions_and_deletions() {
    let ws = temp_ws("p2_lines");
    create_gen09_sample_project(&ws).expect("seed sample project");

    // --- Case A: External adds a new line + assigns it to shot1 while local edits shot1.title ---
    let base_sha = workspace_project_sha256(&ws);
    let (mut local_p, mut local_h) = load_v4_workspace(&ws).expect("load local");
    let base_p = local_p.clone();

    let (mut ext_p, ext_h) = load_v4_workspace(&ws).expect("load ext");
    ext_p.lines.push(Line {
        id: "line_ext_added".to_string(),
        speaker: "speaker_a".to_string(),
        text: "Externally added line".to_string(),
        tts_text: None,
        voice_id: "voice_a".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });
    ext_p
        .shot_mut(SAMPLE_SHOT1_ID)
        .unwrap()
        .lines
        .push(ShotLineRef {
            line_id: "line_ext_added".to_string(),
            offset_frames: 12,
        });
    save_v4_workspace_pair(&ws, &ext_p, &ext_h).expect("save ext line");

    local_p.shot_mut(SAMPLE_SHOT1_ID).unwrap().title = "Local title edit".to_string();
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_p),
        base_sha.as_deref(),
        &mut local_p,
        &mut local_h,
    )
    .expect("local merge save must not fail with unknown line");

    let (after_a, _) = load_v4_workspace(&ws).expect("reload A");
    after_a.validate().expect("after A valid");
    assert!(after_a.line("line_ext_added").is_some());
    assert!(after_a
        .shot(SAMPLE_SHOT1_ID)
        .unwrap()
        .lines
        .iter()
        .any(|lr| lr.line_id == "line_ext_added"));
    assert_eq!(after_a.shot(SAMPLE_SHOT1_ID).unwrap().title, "Local title edit");

    // --- Case B: Both external and local independently create same-ID new line + assign to shot1 ---
    let base_sha_b = workspace_project_sha256(&ws);
    let (mut local_b, mut local_hb) = load_v4_workspace(&ws).expect("load local B");
    let base_b = local_b.clone();

    let (mut ext_b, ext_hb) = load_v4_workspace(&ws).expect("load ext B");
    ext_b.lines.push(Line {
        id: "line_same_id".to_string(),
        speaker: "speaker_ext".to_string(),
        text: "Disk version of same ID".to_string(),
        tts_text: None,
        voice_id: "voice_ext".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });
    ext_b
        .shot_mut(SAMPLE_SHOT1_ID)
        .unwrap()
        .lines
        .push(ShotLineRef {
            line_id: "line_same_id".to_string(),
            offset_frames: 20,
        });
    save_v4_workspace_pair(&ws, &ext_b, &ext_hb).expect("save ext B");

    local_b.lines.push(Line {
        id: "line_same_id".to_string(),
        speaker: "speaker_local".to_string(),
        text: "Local version of same ID".to_string(),
        tts_text: None,
        voice_id: "voice_local".to_string(),
        audio: None,
        audio_text_sha256: None,
        subtitle_only: false,
    });
    local_b
        .shot_mut(SAMPLE_SHOT1_ID)
        .unwrap()
        .lines
        .push(ShotLineRef {
            line_id: "line_same_id".to_string(),
            offset_frames: 24,
        });
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_b),
        base_sha_b.as_deref(),
        &mut local_b,
        &mut local_hb,
    )
    .expect("same-ID line collision merge must succeed");

    let (after_b, _) = load_v4_workspace(&ws).expect("reload B");
    after_b.validate().expect("after B valid");
    assert_eq!(
        after_b.line("line_same_id").unwrap().text,
        "Disk version of same ID"
    );
    let rehomed_local = after_b
        .lines
        .iter()
        .find(|l| l.text == "Local version of same ID")
        .expect("local colliding line preserved under fresh ID");
    assert_ne!(rehomed_local.id, "line_same_id");
    let shot1_line_ids: Vec<&str> = after_b
        .shot(SAMPLE_SHOT1_ID)
        .unwrap()
        .lines
        .iter()
        .map(|lr| lr.line_id.as_str())
        .collect();
    assert!(shot1_line_ids.contains(&"line_same_id"));
    assert!(shot1_line_ids.contains(&rehomed_local.id.as_str()));

    // --- Case C1: Local explicitly deletes a base line; disk edits shot title -> stays deleted ---
    let base_sha_c1 = workspace_project_sha256(&ws);
    let (mut local_c1, mut local_hc1) = load_v4_workspace(&ws).expect("load C1");
    let base_c1 = local_c1.clone();

    let (mut ext_c1, ext_hc1) = load_v4_workspace(&ws).expect("load ext C1");
    ext_c1.shot_mut(SAMPLE_SHOT2_ID).unwrap().title = "Disk shot2 edit".to_string();
    save_v4_workspace_pair(&ws, &ext_c1, &ext_hc1).expect("save ext C1");

    local_c1.lines.retain(|l| l.id != "line_ext_added");
    for s in &mut local_c1.shots {
        s.lines.retain(|lr| lr.line_id != "line_ext_added");
    }
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_c1),
        base_sha_c1.as_deref(),
        &mut local_c1,
        &mut local_hc1,
    )
    .expect("local delete line merge");
    let (after_c1, _) = load_v4_workspace(&ws).expect("reload C1");
    after_c1.validate().expect("after C1 valid");
    assert!(
        after_c1.line("line_ext_added").is_none(),
        "locally deleted base line must NOT be resurrected"
    );
    assert_eq!(after_c1.shot(SAMPLE_SHOT2_ID).unwrap().title, "Disk shot2 edit");

    // --- Case C2: Disk explicitly deletes an untouched base line; local edits shot title -> honored ---
    let base_sha_c2 = workspace_project_sha256(&ws);
    let (mut local_c2, mut local_hc2) = load_v4_workspace(&ws).expect("load C2");
    let base_c2 = local_c2.clone();

    let (mut ext_c2, ext_hc2) = load_v4_workspace(&ws).expect("load ext C2");
    ext_c2.lines.retain(|l| l.id != "line_same_id");
    for s in &mut ext_c2.shots {
        s.lines.retain(|lr| lr.line_id != "line_same_id");
    }
    save_v4_workspace_pair(&ws, &ext_c2, &ext_hc2).expect("save ext C2");

    local_c2.shot_mut(SAMPLE_SHOT2_ID).unwrap().title = "Local shot2 edit C2".to_string();
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_c2),
        base_sha_c2.as_deref(),
        &mut local_c2,
        &mut local_hc2,
    )
    .expect("disk delete line merge");
    let (after_c2, _) = load_v4_workspace(&ws).expect("reload C2");
    after_c2.validate().expect("after C2 valid");
    assert!(
        after_c2.line("line_same_id").is_none(),
        "disk deletion of untouched base line must be honored"
    );
    assert_eq!(after_c2.shot(SAMPLE_SHOT2_ID).unwrap().title, "Local shot2 edit C2");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r12_p3_external_added_shots_shot_ids_takes_collisions_and_deletions() {
    let ws = temp_ws("p3_shots");
    create_gen09_sample_project(&ws).expect("seed sample project");

    let ext_take_rel = "media/ext_new_shot_take.mp4";
    synth_mp4(&ws.join(ext_take_rel), 48, 301, "ext_shot_take");
    let ext_take_ref = FileRef::from_file(&ws.join(ext_take_rel), ext_take_rel).expect("hash");

    // --- Case A: External adds shot + chapter.shot_ids placement + take on new shot ---
    let base_sha = workspace_project_sha256(&ws);
    let (mut local_p, mut local_h) = load_v4_workspace(&ws).expect("load local");
    let base_p = local_p.clone();

    let (mut ext_p, ext_h) = load_v4_workspace(&ws).expect("load ext");
    ext_p.shots.push(Shot {
        id: "shot_ext_mid".to_string(),
        title: "Inserted Mid Shot".to_string(),
        direction: "wide shot".to_string(),
        duration_frames: 48,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: Some("take_ext_mid".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    });
    ext_p.takes.push(Take {
        id: "take_ext_mid".to_string(),
        shot_id: "shot_ext_mid".to_string(),
        origin: TakeOrigin::Imported,
        video: ext_take_ref.clone(),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    });
    ext_p.chapter.shot_ids.insert(1, "shot_ext_mid".to_string());
    save_v4_workspace_pair(&ws, &ext_p, &ext_h).expect("save ext shot");

    local_p.shot_mut(SAMPLE_SHOT1_ID).unwrap().title = "Local shot1 edit".to_string();
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_p),
        base_sha.as_deref(),
        &mut local_p,
        &mut local_h,
    )
    .expect("merge external shot + take");

    let (after_a, _) = load_v4_workspace(&ws).expect("reload A");
    after_a.validate().expect("after A valid");
    assert_eq!(after_a.shot(SAMPLE_SHOT1_ID).unwrap().title, "Local shot1 edit");
    let mid_shot = after_a.shot("shot_ext_mid").expect("new shot preserved");
    assert_eq!(mid_shot.selected_take_id.as_deref(), Some("take_ext_mid"));
    assert!(
        after_a.take("take_ext_mid").is_some(),
        "take on newly added external shot must NOT be dropped"
    );
    assert_eq!(
        after_a.chapter.shot_ids[1], "shot_ext_mid",
        "chapter.shot_ids order must preserve inserted position"
    );

    // --- Case B: Both sides independently create same-ID shot AND same-ID take ---
    let base_sha_b = workspace_project_sha256(&ws);
    let (mut local_b, mut local_hb) = load_v4_workspace(&ws).expect("load local B");
    let base_b = local_b.clone();

    let (mut ext_b, ext_hb) = load_v4_workspace(&ws).expect("load ext B");
    ext_b.shots.push(Shot {
        id: "shot_dup_id".to_string(),
        title: "Disk dup shot".to_string(),
        direction: "disk".to_string(),
        duration_frames: 48,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: Some("take_dup_id".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    });
    ext_b.takes.push(Take {
        id: "take_dup_id".to_string(),
        shot_id: "shot_dup_id".to_string(),
        origin: TakeOrigin::Imported,
        video: ext_take_ref.clone(),
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    });
    ext_b.chapter.shot_ids.push("shot_dup_id".to_string());
    save_v4_workspace_pair(&ws, &ext_b, &ext_hb).expect("save ext B");

    let local_take_rel = "media/local_dup_shot_take.mp4";
    synth_mp4(&ws.join(local_take_rel), 48, 302, "local_shot_take");
    let local_take_ref = FileRef::from_file(&ws.join(local_take_rel), local_take_rel).expect("hash");
    local_b.shots.push(Shot {
        id: "shot_dup_id".to_string(),
        title: "Local dup shot".to_string(),
        direction: "local".to_string(),
        duration_frames: 48,
        lines: Vec::new(),
        sheet_ids: Vec::new(),
        selected_take_id: Some("take_dup_id".to_string()),
        approved_take_id: None,
        quality_tier: QualityTier::Draft,
        blocking: None,
        first_frames: Vec::new(),
        selected_first_frame_id: None,
        approved_first_frame_id: None,
        no_first_frame: true,
        part_label: None,
        act_label: None,
    });
    local_b.takes.push(Take {
        id: "take_dup_id".to_string(),
        shot_id: "shot_dup_id".to_string(),
        origin: TakeOrigin::Generated,
        video: local_take_ref,
        in_frame: 0,
        frame_count: 48,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Draft),
        first_frame_sha256: None,
    });
    local_b.chapter.shot_ids.push("shot_dup_id".to_string());
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_b),
        base_sha_b.as_deref(),
        &mut local_b,
        &mut local_hb,
    )
    .expect("same-ID shot+take collision merge must succeed");

    let (after_b, _) = load_v4_workspace(&ws).expect("reload B");
    after_b.validate().expect("after B valid");
    let disk_dup = after_b.shot("shot_dup_id").expect("disk dup shot present");
    assert_eq!(disk_dup.title, "Disk dup shot");
    assert_eq!(disk_dup.selected_take_id.as_deref(), Some("take_dup_id"));
    assert_eq!(after_b.take("take_dup_id").unwrap().shot_id, "shot_dup_id");

    let local_dup = after_b
        .shots
        .iter()
        .find(|s| s.title == "Local dup shot")
        .expect("local colliding shot preserved under fresh ID");
    assert_ne!(local_dup.id, "shot_dup_id");
    assert!(after_b.chapter.shot_ids.contains(&"shot_dup_id".to_string()));
    assert!(after_b.chapter.shot_ids.contains(&local_dup.id));
    let local_dup_tid = local_dup.selected_take_id.as_deref().expect("local dup take");
    assert_ne!(local_dup_tid, "take_dup_id");
    assert_eq!(after_b.take(local_dup_tid).unwrap().shot_id, local_dup.id);

    // --- Case C1: Local explicitly deletes a base shot; disk edits another shot -> stays deleted ---
    let base_sha_c1 = workspace_project_sha256(&ws);
    let (mut local_c1, mut local_hc1) = load_v4_workspace(&ws).expect("load C1");
    let base_c1 = local_c1.clone();

    let (mut ext_c1, ext_hc1) = load_v4_workspace(&ws).expect("load ext C1");
    ext_c1.shot_mut(SAMPLE_SHOT2_ID).unwrap().title = "Ext shot2 title".to_string();
    save_v4_workspace_pair(&ws, &ext_c1, &ext_hc1).expect("save ext C1");

    local_c1.shots.retain(|s| s.id != "shot_ext_mid");
    local_c1.chapter.shot_ids.retain(|sid| sid != "shot_ext_mid");
    local_c1.takes.retain(|t| t.shot_id != "shot_ext_mid");
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_c1),
        base_sha_c1.as_deref(),
        &mut local_c1,
        &mut local_hc1,
    )
    .expect("local delete shot merge");
    let (after_c1, _) = load_v4_workspace(&ws).expect("reload C1");
    after_c1.validate().expect("after C1 valid");
    assert!(after_c1.shot("shot_ext_mid").is_none());
    assert!(!after_c1.chapter.shot_ids.contains(&"shot_ext_mid".to_string()));
    assert!(after_c1.take("take_ext_mid").is_none());
    assert_eq!(after_c1.shot(SAMPLE_SHOT2_ID).unwrap().title, "Ext shot2 title");

    // --- Case C2: Disk deletes untouched base shot -> honored; disk deletes locally edited shot -> kept ---
    let base_sha_c2 = workspace_project_sha256(&ws);
    let (mut local_c2, mut local_hc2) = load_v4_workspace(&ws).expect("load C2");
    let base_c2 = local_c2.clone();
    let local_dup_id = local_dup.id.clone();

    let (mut ext_c2, ext_hc2) = load_v4_workspace(&ws).expect("load ext C2");
    // Disk deletes BOTH shot_dup_id (untouched by local) and local_dup_id (edited by local!)
    for del_id in ["shot_dup_id", local_dup_id.as_str()] {
        ext_c2.shots.retain(|s| s.id != del_id);
        ext_c2.chapter.shot_ids.retain(|sid| sid != del_id);
        ext_c2.takes.retain(|t| t.shot_id != del_id);
    }
    save_v4_workspace_pair(&ws, &ext_c2, &ext_hc2).expect("save ext C2");

    // Local edits local_dup_id, leaves shot_dup_id untouched
    local_c2.shot_mut(&local_dup_id).unwrap().title = "Local edited dup shot".to_string();
    save_v4_workspace_pair_merging_disk(
        &ws,
        Some(&base_c2),
        base_sha_c2.as_deref(),
        &mut local_c2,
        &mut local_hc2,
    )
    .expect("disk delete shot merge");

    let (after_c2, _) = load_v4_workspace(&ws).expect("reload C2");
    after_c2.validate().expect("after C2 valid");
    assert!(
        after_c2.shot("shot_dup_id").is_none(),
        "untouched disk-deleted shot must be removed"
    );
    assert!(!after_c2.chapter.shot_ids.contains(&"shot_dup_id".to_string()));
    assert_eq!(
        after_c2.shot(&local_dup_id).expect("edited shot preserved").title,
        "Local edited dup shot"
    );
    assert!(after_c2.chapter.shot_ids.contains(&local_dup_id));

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r12_p7_import_voice_records_start_time_text_hash_on_concurrent_edit() {
    let ws = temp_ws("p7_voice_hash");
    create_gen09_sample_project(&ws).expect("seed sample project");

    let (proj0, _) = load_v4_workspace(&ws).expect("load ws");
    let target_line = proj0
        .lines
        .iter()
        .find(|l| !l.subtitle_only)
        .expect("voiced line")
        .clone();
    let old_text = target_line.text.clone();
    let old_sha = sha256_bytes(old_text.as_bytes());
    let line_id = target_line.id.clone();

    // 1. Sanity check: unchanged text during import -> NOT stale
    let small_wav = ws.join("voice_unchanged.wav");
    make_wav(&small_wav, 48_000 / 4, 0.25);
    import_voice_for_line(&ws, &line_id, &small_wav, false).expect("import unchanged");
    let (proj_same, _) = load_v4_workspace(&ws).expect("reload unchanged");
    let l_same = proj_same.line(&line_id).unwrap();
    assert_eq!(l_same.audio_text_sha256.as_deref(), Some(old_sha.as_str()));
    assert!(!l_same.is_audio_stale_for_text());

    // 2. Concurrent text edit during a large (~38 MiB) WAV import copy -> MUST record start-time
    //    text SHA-256 and mark `is_audio_stale_for_text() == true`!
    let big_wav = ws.join("voice_big_concurrent.wav");
    // 20_000_000 mono i16 samples ~= 40 MB -> copy + sync_data + sha256 takes > 30ms
    make_wav(&big_wav, 20_000_000, 0.35);

    let ws_bg = ws.clone();
    let line_id_bg = line_id.clone();
    let new_text = format!("{old_text} [concurrently revised]");
    let new_text_bg = new_text.clone();

    let existing_wavs: std::collections::BTreeSet<String> = fs::read_dir(ws.join("audio/lines"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let existing_wavs_bg = existing_wavs.clone();

    let edit_handle = thread::spawn(move || {
        // Wait until a brand-new staged destination file appears in audio/lines/ so we know
        // import_voice_for_line has already loaded the start-time project and is mid-copy!
        let lines_dir = ws_bg.join("audio/lines");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut saw_new_file: Option<String> = None;
        while Instant::now() < deadline {
            if let Ok(rd) = fs::read_dir(&lines_dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.ends_with(".wav") && !existing_wavs_bg.contains(&name) {
                        saw_new_file = Some(name);
                        break;
                    }
                }
                if saw_new_file.is_some() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }

        let base_sha = workspace_project_sha256(&ws_bg);
        let (mut p, mut h) = load_v4_workspace(&ws_bg).expect("load for text edit");
        let base_p = p.clone();
        p.line_mut(&line_id_bg).unwrap().text = new_text_bg;
        save_v4_workspace_pair_merging_disk(
            &ws_bg,
            Some(&base_p),
            base_sha.as_deref(),
            &mut p,
            &mut h,
        )
        .expect("save concurrent text edit");
        saw_new_file
    });

    import_voice_for_line(&ws, &line_id, &big_wav, false).expect("import big wav");
    let staged_name = edit_handle
        .join()
        .expect("edit thread join")
        .expect("text edit thread must observe staging file during import copy");

    let (proj_after, _) = load_v4_workspace(&ws).expect("reload after concurrent edit");
    proj_after.validate().expect("valid after concurrent voice import");
    let line_after = proj_after.line(&line_id).unwrap();
    assert_eq!(line_after.text, new_text, "concurrent text edit must be preserved");
    assert!(
        line_after
            .audio
            .as_ref()
            .is_some_and(|a| a.path.ends_with(&staged_name)),
        "new voice WAV '{staged_name}' must be attached: {:?}",
        line_after.audio
    );
    assert_eq!(
        line_after.audio_text_sha256.as_deref(),
        Some(old_sha.as_str()),
        "audio_text_sha256 must reflect the start-time dialogue text, not the edited text"
    );
    assert!(
        line_after.is_audio_stale_for_text(),
        "voice recorded for old text must be marked stale after concurrent text edit"
    );

    let _ = fs::remove_dir_all(&ws);
}
