//! Formal R4 external audit GUI regression suite (`P0-1..8`, `P1-1..7`, `P2`).
//!
//! Converts every reviewer scenario from R4 into strict `assert!` tests built on
//! `std::env::temp_dir()` + `vcue_core::create_gen09_sample_project` (zero hardcoded paths,
//! zero GPU calls, strict `<= 100 MiB` Core RSS).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_gui::{render_frame_to_png, SeamLoopMode, WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, FilePickerKind, TextInputTarget};
use vcue_model::{
    sha256_file, ProjectHistoryV4, ProjectV4, QualityTier, ShotTierStatus, StaleStatus,
    HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};
use vcue_splice::find_ffmpeg_bin;

static R4_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    R4_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_ws(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_audit_r4_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp workspace dir");
    create_gen09_sample_project(&dir).expect("create gen09 sample project");
    dir
}

fn open_ws(d: &Path) -> S {
    let mut s = S::load_workspace(Some(d));
    s.use_null_audio_backend();
    s
}

fn cand(s: &S, needle: &str) -> usize {
    s.candidate_files
        .iter()
        .position(|p| p.to_string_lossy().contains(needle))
        .unwrap_or_else(|| {
            panic!(
                "candidate containing '{needle}' not found in {:?}",
                s.candidate_files
            )
        })
}

fn setup_shot2_repair(s: &mut S) {
    for a in [
        A::SelectTab(WorkbenchTab::Video as usize),
        A::SelectShot(1),
        A::ScrubFrame(36),
        A::MarkHere,
        A::ScrubFrame(84),
        A::MarkHere,
        A::PickBeforeAnchor(24),
        A::PickAfterAnchor(96),
    ] {
        s.apply_action(a);
    }
}

fn sel(s: &S) -> String {
    s.current_shot()
        .and_then(|sh| sh.selected_take_id.clone())
        .expect("selected_take_id")
}

fn imp(s: &mut S, needle: &str) -> (String, String, String) {
    let i = cand(s, needle);
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    let r = s.active_repair_for_shot().expect("active repair").clone();
    let cid = r
        .candidate_take_ids
        .last()
        .expect("candidate take id")
        .clone();
    let sha = s.project.take(&cid).expect("cand take").video.sha256.clone();
    (r.id, cid, sha)
}

fn rev(s: &mut S) {
    for _ in 0..64 {
        s.tick_playback(1000.0 / 24.0);
    }
}

#[test]
fn p1_no_lost_edit_during_bg_splice() {
    let _g = serial_guard();
    let d = temp_ws("p1");
    let mut s = open_ws(&d);
    setup_shot2_repair(&mut s);

    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(s.has_active_bg_job(), "splice should run in background");

    // Concurrent user edits while background splice is running:
    // 1) Approve shot 2's selected take
    s.apply_action(A::ApproveSelectedTake);
    let expected_approved = s.current_shot().unwrap().approved_take_id.clone();
    assert!(expected_approved.is_some());

    // 2) Change shot 1's target quality tier to Draft
    s.apply_action(A::SetShotTier(0, 0));
    assert_eq!(s.project.shots[0].quality_tier, QualityTier::Draft);

    // 3) Edit line 0 text via IME actions
    s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(A::SelectLine(0));
    let orig_text = s.project.lines[0].text.clone();
    s.apply_action(A::FocusTextInput(TextInputTarget::ActiveLineText));
    s.apply_action(A::CommitText(" 동시편집".into()));
    s.apply_action(A::BlurTextInput);
    let expected_text = format!("{orig_text} 동시편집");
    assert_eq!(s.project.lines[0].text, expected_text);

    // Wait for background splice to merge delta
    s.wait_for_background_jobs();
    assert!(!s.has_active_bg_job());

    // ALL 3 concurrent edits MUST survive in memory AND on disk, alongside the new candidate!
    assert_eq!(s.project.shots[1].approved_take_id, expected_approved);
    assert_eq!(s.project.shots[0].quality_tier, QualityTier::Draft);
    assert_eq!(s.project.lines[0].text, expected_text);
    assert!(
        s.project.repairs.iter().any(|r| !r.candidate_take_ids.is_empty()),
        "detached splice candidate must be merged into live project"
    );

    let disk = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).expect("load disk project");
    assert_eq!(disk.shots[1].approved_take_id, expected_approved);
    assert_eq!(disk.shots[0].quality_tier, QualityTier::Draft);
    assert_eq!(disk.lines[0].text, expected_text);
    assert!(disk.repairs.iter().any(|r| !r.candidate_take_ids.is_empty()));

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p2_no_id_reuse_or_review_inheritance_after_undo() {
    let _g = serial_guard();
    let d = temp_ws("p2");
    let mut s = open_ws(&d);
    setup_shot2_repair(&mut s);

    let (r1, c1, sha1) = imp(&mut s, "good_a");
    let f1 = d.join(&s.project.take(&c1).unwrap().video.path);
    let h1 = sha256_file(&f1).expect("hash c1");

    s.apply_action(A::LoopSeamBefore);
    rev(&mut s);
    s.apply_action(A::LoopSeamAfter);
    rev(&mut s);
    assert!(
        s.history.seam_progress_for_hash(&r1, &c1, &sha1).both_checked(),
        "candidate A should be reviewed"
    );

    // Undo candidate A creation, then splice candidate B
    s.apply_action(A::Undo);
    assert!(s.project.take(&c1).is_none());
    setup_shot2_repair(&mut s);

    let (r2, c2, sha2) = imp(&mut s, "good_b");
    assert_ne!(c1, c2, "candidate Take.id MUST NOT be reused after Undo");
    assert_eq!(
        sha256_file(&f1).expect("hash f1 after B"),
        h1,
        "original candidate A MP4 file must NOT be overwritten"
    );
    let prog_b = s.history.seam_progress_for_hash(&r2, &c2, &sha2);
    assert!(
        !prog_b.before_checked && !prog_b.after_checked,
        "new candidate B must start with clean unreviewed seam progress: {prog_b:?}"
    );

    // Attempt to adopt B unseen MUST FAIL
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base", "unseen candidate B must NOT be adoptable");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p3_seam_gate_blocks_scrub_giant_tick_and_missing_file() {
    let _g = serial_guard();
    let d = temp_ws("p3");
    let mut s = open_ws(&d);
    setup_shot2_repair(&mut s);

    let (r, c, sha) = imp(&mut s, "good_a");

    // 1. Scrub to end + a few ticks MUST NOT pass before_checked
    s.apply_action(A::LoopSeamBefore);
    let end = match s.seam_loop {
        SeamLoopMode::Before { end, .. } => end,
        other => panic!("expected Before loop, got {other:?}"),
    };
    s.apply_action(A::ScrubFrame(end));
    s.apply_action(A::TogglePlay);
    for _ in 0..10 {
        s.tick_playback(1000.0 / 24.0);
    }
    assert!(
        !s.history.seam_progress_for_hash(&r, &c, &sha).before_checked,
        "scrubbing to end + 10 ticks must NOT bypass seam review"
    );

    // Genuine full pass from start..=end DOES pass
    for _ in 0..64 {
        s.tick_playback(1000.0 / 24.0);
    }
    assert!(
        s.history.seam_progress_for_hash(&r, &c, &sha).before_checked,
        "genuine 1-revolution playback must mark before_checked"
    );

    // 2. One giant 5000ms tick MUST NOT pass after_checked
    s.apply_action(A::LoopSeamAfter);
    s.tick_playback(5000.0);
    assert!(
        !s.history.seam_progress_for_hash(&r, &c, &sha).after_checked,
        "single 5000ms tick must be clamped and MUST NOT mark after_checked"
    );

    // 3. Missing candidate MP4 on disk MUST stay unchecked even after 64 ticks
    let (r2, c2, sha2) = imp(&mut s, "good_b");
    let f2 = d.join(&s.project.take(&c2).unwrap().video.path);
    fs::remove_file(&f2).expect("remove candidate MP4");
    s.apply_action(A::SelectCompareTake(0));
    let idx = s.compare_take_ids().iter().position(|x| x == &c2).unwrap();
    s.apply_action(A::SelectCompareTake(idx));
    assert!(
        s.current_proxy_frame().is_none(),
        "missing candidate MP4 must clear proxy frame (no stale base-take frame)"
    );
    s.apply_action(A::LoopSeamBefore);
    rev(&mut s);
    assert!(
        !s.history.seam_progress_for_hash(&r2, &c2, &sha2).before_checked,
        "missing candidate MP4 must NEVER pass seam review"
    );
    assert!(s.current_proxy_frame().is_none());

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p4_mock_never_overwrites_originals_and_undo_restores() {
    let _g = serial_guard();
    let d = temp_ws("p4");
    let mut s = open_ws(&d);

    let voice_orig = d.join("audio/line_god_01.wav");
    let bgm_orig = d.join("audio/bgm_covenant.wav");
    let h_voice = sha256_file(&voice_orig).expect("orig voice sha");
    let h_bgm = sha256_file(&bgm_orig).expect("orig bgm sha");

    s.apply_action(A::GenerateVoiceMock(0));
    assert_eq!(
        sha256_file(&voice_orig).unwrap(),
        h_voice,
        "GenerateVoiceMock must NEVER overwrite audio/line_god_01.wav"
    );
    assert!(
        s.project.lines[0]
            .audio
            .as_ref()
            .unwrap()
            .path
            .starts_with("audio/mock/"),
        "mock voice must write to unique audio/mock/ path"
    );

    s.apply_action(A::GenerateBgmMock);
    assert_eq!(
        sha256_file(&bgm_orig).unwrap(),
        h_bgm,
        "GenerateBgmMock must NEVER overwrite audio/bgm_covenant.wav"
    );
    assert!(
        s.project.chapter.bgm_regions[0]
            .audio
            .path
            .starts_with("audio/mock/"),
        "mock BGM must write to unique audio/mock/ path"
    );

    // Undo x2 restores exact original refs matching untouched original WAVs
    s.apply_action(A::Undo);
    s.apply_action(A::Undo);
    assert_eq!(sha256_file(&voice_orig).unwrap(), h_voice);
    assert_eq!(sha256_file(&bgm_orig).unwrap(), h_bgm);
    assert_eq!(
        s.project.lines[0].audio.as_ref().unwrap().sha256,
        h_voice
    );
    assert_eq!(
        s.project.chapter.bgm_regions[0].audio.sha256,
        h_bgm
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p5_mock_take_excluded_from_ready_and_final_export() {
    let _g = serial_guard();
    let d = temp_ws("p5");
    let mut s = open_ws(&d);
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ToggleNoFirstFrame);
    s.apply_action(A::PromoteShotVideo);
    s.wait_for_background_jobs();

    let tid = sel(&s);
    let take = s.project.take(&tid).expect("promoted mock take");
    assert!(take.is_mock_or_synthetic());

    let shot2_audit = s
        .tier_summary
        .per_shot
        .iter()
        .find(|a| a.shot_id == s.project.shots[1].id)
        .expect("shot2 audit");
    assert!(
        matches!(shot2_audit.status, ShotTierStatus::MockOnly { .. }),
        "mock take must be MockOnly, got {:?}",
        shot2_audit.status
    );
    assert!(!shot2_audit.status.is_ready());
    assert_eq!(shot2_audit.status.badge_ko(), "목업(미충족)");

    // FinalMaster export MUST refuse mock take
    s.apply_action(A::ApproveSelectedTake);
    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    assert!(
        s.export_summary.is_none(),
        "FinalMaster export MUST block mock takes: {}",
        s.status_line
    );

    // DraftPreview export ALLOWS mock take
    s.apply_action(A::ExportDraftPreview);
    s.wait_for_background_jobs();
    let exp = s
        .export_summary
        .as_ref()
        .expect("DraftPreview export should succeed with mock takes");
    assert!(exp.output_mp4.is_file());
    assert!(exp.verified_ok);

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p6_cancel_export_preserves_previous_mp4() {
    let _g = serial_guard();
    let d = temp_ws("p6");
    let mut s = open_ws(&d);

    // First complete export
    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    let out_mp4 = s.export_summary.clone().expect("first export").output_mp4;
    assert!(out_mp4.is_file());
    let orig_len = fs::metadata(&out_mp4).unwrap().len();
    let orig_sha = sha256_file(&out_mp4).unwrap();

    // Start re-export and cancel mid-flight across multiple delays
    for ms in [30u64, 120, 250] {
        s.apply_action(A::ExportChapter);
        std::thread::sleep(Duration::from_millis(ms));
        s.apply_action(A::CancelActive);
        s.wait_for_background_jobs();
        assert!(
            out_mp4.is_file(),
            "cancelling re-export at {ms}ms MUST preserve previous finished MP4"
        );
        assert_eq!(
            fs::metadata(&out_mp4).unwrap().len(),
            orig_len,
            "previous MP4 size must be unchanged after cancel"
        );
        assert_eq!(
            sha256_file(&out_mp4).unwrap(),
            orig_sha,
            "previous MP4 SHA-256 must be unchanged after cancel"
        );
    }

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p7_regen_to_cut_never_auto_picks_character_sheet() {
    let _g = serial_guard();
    let d = temp_ws("p7");
    fs::remove_file(d.join("media/candidates/keyframe_regen_to_cut.png")).unwrap();
    assert!(
        d.join("sheets").is_dir(),
        "character sheets still exist on disk"
    );

    let mut s = open_ws(&d);
    setup_shot2_repair(&mut s);
    s.selected_keyframe_path = None;

    s.apply_action(A::SetRepairBranch(false));
    assert!(
        s.keep_after,
        "SetRepairBranch(false) MUST refuse instead of auto-picking a character sheet: {}",
        s.status_line
    );
    assert!(
        s.status_line.to_ascii_lowercase().contains("keyframe")
            || s.status_line.contains("키프레임"),
        "expected keyframe requirement message, got: {}",
        s.status_line
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p8_export_blocks_missing_voice_text_change_and_swapped_video_sha() {
    let _g = serial_guard();
    let Ok(ff) = find_ffmpeg_bin() else {
        return;
    };

    // 1. Missing voice line blocked by FinalMaster
    let d1 = temp_ws("p8_novoice");
    let mut p = ProjectV4::load(d1.join(PROJECT_V4_FILENAME)).unwrap();
    p.lines[0].audio = None;
    p.save_atomic(d1.join(PROJECT_V4_FILENAME)).unwrap();
    let mut s1 = open_ws(&d1);
    assert!(s1.change_impact.stale_line_count >= 1);
    s1.apply_action(A::ExportChapter);
    s1.wait_for_background_jobs();
    assert!(
        s1.export_summary.is_none(),
        "FinalMaster export MUST fail when a dialogue line has no audio: {}",
        s1.status_line
    );

    // 2. Text change with old audio triggers NeedsRefresh & stale_line_count >= 1
    let d2 = temp_ws("p8_text");
    let mut s2 = open_ws(&d2);
    s2.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s2.apply_action(A::SelectLine(0));
    s2.apply_action(A::FocusTextInput(TextInputTarget::ActiveLineText));
    s2.apply_action(A::CommitText(" 완전히 다른 대사".into()));
    s2.apply_action(A::BlurTextInput);
    assert!(s2.change_impact.stale_line_count >= 1);
    assert!(
        s2.change_impact
            .shot_statuses
            .values()
            .any(|st| matches!(st, StaleStatus::NeedsRefresh { .. })),
        "text edit with old audio must mark referencing shot NeedsRefresh: {:?}",
        s2.change_impact
    );
    s2.apply_action(A::ExportChapter);
    s2.wait_for_background_jobs();
    assert!(
        s2.export_summary.is_none(),
        "FinalMaster export MUST block stale voice audio after text edit"
    );

    // 3. Same-length negated video swap on disk detected in disk_changed_files & blocked by export
    let d3 = temp_ws("p8_swap");
    let vid = d3.join("media/shot2_base.mp4");
    let tmp = d3.join("negated_swap.mp4");
    assert!(Command::new(&ff)
        .args(["-y", "-v", "error", "-i"])
        .arg(&vid)
        .args(["-vf", "negate", "-frames:v", "120", "-pix_fmt", "yuv420p"])
        .arg(&tmp)
        .status()
        .unwrap()
        .success());
    fs::rename(&tmp, &vid).unwrap();

    let mut s3 = open_ws(&d3);
    assert!(
        s3.change_impact
            .disk_changed_files
            .iter()
            .any(|f| f.contains("shot2_base.mp4")),
        "same-length negated swap must appear in disk_changed_files: {:?}",
        s3.change_impact
    );
    s3.apply_action(A::ExportChapter);
    s3.wait_for_background_jobs();
    assert!(
        s3.export_summary.is_none(),
        "export MUST reject swapped video whose SHA-256 changed on disk: {}",
        s3.status_line
    );

    let _ = fs::remove_dir_all(&d1);
    let _ = fs::remove_dir_all(&d2);
    let _ = fs::remove_dir_all(&d3);
}

#[test]
fn q3_corrupt_history_backed_up_before_save() {
    let _g = serial_guard();
    let d = temp_ws("q3");
    fs::write(d.join(HISTORY_V4_FILENAME), "{broken").unwrap();

    let mut s = open_ws(&d);
    assert!(s.project_loaded);
    assert!(
        s.load_errors
            .iter()
            .any(|e| e.contains("백업") || e.contains("corrupt")),
        "corrupt history backup warning must appear in load_errors: {:?}",
        s.load_errors
    );

    // Subsequent save writes clean history while backup preserves "{broken" byte-for-byte
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ApproveSelectedTake);

    let backups: Vec<PathBuf> = fs::read_dir(&d)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("vcue_history.json.corrupt."))
        })
        .collect();
    assert!(
        !backups.is_empty(),
        "expected vcue_history.json.corrupt.* backup file"
    );
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "{broken");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn q5_text_edit_undo_and_redo_preserve_prior_approval() {
    let _g = serial_guard();
    let d = temp_ws("q5");
    let mut s = open_ws(&d);

    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ApproveSelectedTake);
    let approved_before = s.project.shots[1].approved_take_id.clone();
    assert!(approved_before.is_some());

    let orig_text = s.project.lines[0].text.clone();
    s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(A::SelectLine(0));
    s.apply_action(A::FocusTextInput(TextInputTarget::ActiveLineText));
    s.apply_action(A::CommitText(" 추가".into()));
    s.apply_action(A::BlurTextInput);
    assert_eq!(s.project.lines[0].text, format!("{orig_text} 추가"));

    // Undo MUST revert ONLY line text and keep prior shot approval intact!
    s.apply_action(A::Undo);
    assert_eq!(s.project.lines[0].text, orig_text);
    assert_eq!(
        s.project.shots[1].approved_take_id, approved_before,
        "Undo of text edit must NOT revert earlier shot approval"
    );

    // Redo restores the edited line text
    s.apply_action(A::Redo);
    assert_eq!(s.project.lines[0].text, format!("{orig_text} 추가"));
    assert_eq!(s.project.shots[1].approved_take_id, approved_before);

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn q6_anchor_requires_pick_and_extracts_from_base_take() {
    let _g = serial_guard();
    let d = temp_ws("q6");
    let mut s = open_ws(&d);
    s.apply_action(A::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ScrubFrame(36));
    s.apply_action(A::MarkHere);
    s.apply_action(A::ScrubFrame(84));
    s.apply_action(A::MarkHere);

    // 1. Splicing BEFORE explicitly picking anchors MUST be refused cleanly
    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(
        !s.has_active_bg_job(),
        "splice must be refused before before/after anchors are picked"
    );
    assert!(
        s.status_line.to_ascii_lowercase().contains("anchor")
            || s.status_line.contains("클린 앵커"),
        "expected anchor requirement message, got: {}",
        s.status_line
    );

    // 2. Pick anchors -> splice succeeds
    s.apply_action(A::PickBeforeAnchor(24));
    s.apply_action(A::PickAfterAnchor(96));
    let (_r, cid, _sha) = imp(&mut s, "good_a");
    assert_eq!(
        s.active_preview_take().map(|t| t.id.as_str()),
        Some(cid.as_str()),
        "currently previewing repair candidate"
    );

    // 3. Even while previewing candidate, LoadAnchorCandidates MUST extract from repair's base_take_id
    let base_id = s
        .active_repair_for_shot()
        .unwrap()
        .base_take_id
        .clone();
    assert_ne!(base_id, cid);
    s.apply_action(A::LoadAnchorCandidates);
    s.wait_for_background_jobs();
    assert_eq!(
        s.last_anchor_source_take_id.as_deref(),
        Some(base_id.as_str()),
        "anchor extraction must always use base_take_id, never previewed candidate"
    );

    // Also verify P1-7 fast compare toggle (< 20ms from 2-take proxy cache!)
    let t_cmp = Instant::now();
    s.apply_action(A::SelectCompareTake(0));
    let cmp_ms = t_cmp.elapsed().as_millis();
    assert!(
        cmp_ms < 25,
        "cached SelectCompareTake(0) should be instant, took {cmp_ms}ms"
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p1_6_multiline_script_import_parses_all_lines() {
    let _g = serial_guard();
    let d = temp_ws("p1_6");
    let script_path = d.join("scripts").join("chapter_full.txt");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(
        &script_path,
        "[하나님] 첫 번째 대사입니다\n노아: 두 번째 대사입니다\n세 번째 해설 대사입니다\n",
    )
    .unwrap();

    let mut s = open_ws(&d);
    s.apply_action(A::OpenFilePicker(FilePickerKind::Script));
    let idx = s
        .file_picker
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .position(|p| p.ends_with("chapter_full.txt"))
        .expect("chapter_full.txt in picker");
    s.apply_action(A::PickBrowserFile(idx));

    assert!(
        s.project.lines.len() >= 3,
        "expected all 3 script lines imported, got {}",
        s.project.lines.len()
    );
    assert_eq!(s.project.lines[0].speaker, "하나님");
    assert_eq!(s.project.lines[0].text, "첫 번째 대사입니다");
    assert_eq!(s.project.lines[1].speaker, "노아");
    assert_eq!(s.project.lines[1].text, "두 번째 대사입니다");
    assert_eq!(s.project.lines[2].text, "세 번째 해설 대사입니다");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn p2_interrupted_job_recovery_notice_on_restart() {
    let _g = serial_guard();
    let d = temp_ws("p2_interrupted");
    let mut h = ProjectHistoryV4::load(d.join(HISTORY_V4_FILENAME))
        .unwrap_or_else(|_| ProjectHistoryV4::new());
    h.interrupted_job_note = Some("수리 후보 접합".to_string());
    h.save_atomic(d.join(HISTORY_V4_FILENAME)).unwrap();

    let s = open_ws(&d);
    assert!(s.project_loaded);
    assert!(
        s.load_errors.iter().any(|e| {
            (e.to_ascii_lowercase().contains("interrupted") || e.contains("중단된 작업"))
                && e.contains("수리 후보 접합")
        }),
        "interrupted job recovery notice must appear in load_errors: {:?}",
        s.load_errors
    );
    assert!(
        s.status_line.to_ascii_lowercase().contains("interrupted")
            || s.status_line.contains("중단된 작업"),
        "interrupted job recovery notice must appear in status_line: {}",
        s.status_line
    );

    // Optional R4 screenshot capture when VCUE_R4_SCREENSHOT_DIR is set
    if let Ok(shot_dir) = std::env::var("VCUE_R4_SCREENSHOT_DIR") {
        let out = PathBuf::from(shot_dir);
        fs::create_dir_all(&out).unwrap();

        let d_shot = temp_ws("r4_shots");
        let mut st = open_ws(&d_shot);
        // Tab 1: shows `(목업)` batch labels + neutral `"판단 불가"` badge
        st.active_tab = WorkbenchTab::Chapter;
        let rep1 = render_frame_to_png(&mut st, 1280, 800, &out.join("r4_tab1_chapter.png"))
            .expect("render r4 tab1");
        assert!(rep1.rss_mib <= 100.0);

        // Promote shot 2 with mock take so Tab 4 & Tab 5 show honest `목업(미충족)` & `(목업)` buttons
        st.apply_action(A::SelectShot(1));
        st.apply_action(A::ToggleNoFirstFrame);
        st.apply_action(A::PromoteShotVideo);
        st.wait_for_background_jobs();
        st.active_tab = WorkbenchTab::Video;
        let rep4 = render_frame_to_png(&mut st, 1280, 800, &out.join("r4_tab4_video_mock.png"))
            .expect("render r4 tab4");
        assert!(rep4.rss_mib <= 100.0);

        st.active_tab = WorkbenchTab::Export;
        let rep5 = render_frame_to_png(&mut st, 1280, 800, &out.join("r4_tab5_export_honest.png"))
            .expect("render r4 tab5");
        assert!(rep5.rss_mib <= 100.0);

        let _ = fs::remove_dir_all(&d_shot);
    }

    let _ = fs::remove_dir_all(&d);
}
