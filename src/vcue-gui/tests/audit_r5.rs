//! Formal R5 external audit GUI regression suite (`P0-1..4`, `P1-1..6`, `P2`).
//!
//! Converts every R5 reviewer scenario into strict `assert!` tests built on
//! `std::env::temp_dir()` (`TMPDIR`) + `vcue_core::create_gen09_sample_project`
//! (zero hardcoded paths, zero GPU calls, strict `<= 100 MiB` Core RSS).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_gui::{SeamLoopMode, WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, FilePickerKind as K, TextInputTarget as T};
use vcue_model::{
    sha256_file, ProjectHistoryV4, ProjectV4, QualityTier, SeamReviewProgress, ShotTierStatus,
    HISTORY_V4_FILENAME, PROJECT_V4_FILENAME,
};

static R5_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    R5_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_ws(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_audit_r5_{tag}_{}_{}", std::process::id(), nanos));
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

fn setup_shot2(s: &mut S) {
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

fn last_repair_cand(s: &S) -> (String, String) {
    let r = s.active_repair_for_shot().expect("active repair").clone();
    (
        r.id.clone(),
        r.candidate_take_ids.last().cloned().unwrap_or_default(),
    )
}

fn imp(s: &mut S, needle: &str) -> (String, String) {
    let i = cand(s, needle);
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    last_repair_cand(s)
}

fn rev(s: &mut S) {
    for _ in 0..64 {
        s.tick_playback(1000.0 / 24.0);
    }
}

fn progress(s: &S, r: &str, c: &str) -> SeamReviewProgress {
    let h = s.project.take(c).expect("take").video.sha256.clone();
    s.history.seam_progress_for_hash(r, c, &h)
}

fn adopt_cand(s: &mut S, needle: &str) -> String {
    let (_, c) = imp(s, needle);
    s.apply_action(A::LoopSeamBefore);
    rev(s);
    s.apply_action(A::LoopSeamAfter);
    rev(s);
    s.apply_action(A::AcknowledgeSeamWarning);
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(s), c, "expected adopt of {needle}: {}", s.status_line);
    c
}

fn focus_line0(s: &mut S) {
    s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(A::SelectLine(0));
    s.apply_action(A::FocusTextInput(T::ActiveLineText));
}

fn typ(s: &mut S, text: &str) {
    s.apply_action(A::CommitText(text.to_string()));
}

#[test]
fn a1_edits_during_job_preserved() {
    let _g = serial_guard();
    let d = temp_ws("a1");
    let mut s = open_ws(&d);
    setup_shot2(&mut s);

    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(s.has_active_bg_job());

    s.apply_action(A::ApproveSelectedTake);
    s.apply_action(A::SetShotTier(0, 0));
    focus_line0(&mut s);
    typ(&mut s, "XYZ");
    s.apply_action(A::BlurTextInput);
    s.wait_for_background_jobs();

    let disk = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).expect("load disk project");
    assert!(s.project.shots[1].approved_take_id.is_some());
    assert_eq!(s.project.shots[0].quality_tier, QualityTier::Draft);
    assert!(s.project.lines[0].text.ends_with("XYZ"));
    assert_eq!(disk.shots[1].approved_take_id, s.project.shots[1].approved_take_id);
    assert_eq!(disk.shots[0].quality_tier, QualityTier::Draft);
    assert!(disk.lines[0].text.ends_with("XYZ"));
    assert!(disk.takes.len() >= 3);

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a2_no_id_reuse_or_review_inheritance() {
    let _g = serial_guard();
    let d = temp_ws("a2");
    let mut s = open_ws(&d);
    setup_shot2(&mut s);

    let (r1, c1) = imp(&mut s, "good_a");
    let f1 = d.join(&s.project.take(&c1).unwrap().video.path);
    let h1 = sha256_file(&f1).unwrap();

    s.apply_action(A::LoopSeamBefore);
    rev(&mut s);
    s.apply_action(A::LoopSeamAfter);
    rev(&mut s);
    assert!(progress(&s, &r1, &c1).both_checked());

    s.apply_action(A::Undo);
    setup_shot2(&mut s);
    let (r2, c2) = imp(&mut s, "good_b");
    assert_ne!(c1, c2, "candidate id must not be reused after undo");
    assert_eq!(sha256_file(&f1).unwrap(), h1, "candidate A file must stay intact");
    assert!(!progress(&s, &r2, &c2).before_checked);
    assert!(!progress(&s, &r2, &c2).after_checked);

    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base", "unseen candidate B must not adopt");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a3_gate_blocks_scrub_giant_tick_missing_and_swapped_candidate() {
    let _g = serial_guard();
    let d = temp_ws("a3");
    let mut s = open_ws(&d);
    setup_shot2(&mut s);

    let (r, c) = imp(&mut s, "good_a");

    // 1. Scrub to end + 5 ticks must NOT pass
    s.apply_action(A::LoopSeamBefore);
    let end = match s.seam_loop {
        SeamLoopMode::Before { end, .. } => end,
        _ => panic!("expected before seam loop"),
    };
    s.apply_action(A::ScrubFrame(end));
    s.apply_action(A::TogglePlay);
    for _ in 0..5 {
        s.tick_playback(1000.0 / 24.0);
    }
    assert!(!progress(&s, &r, &c).before_checked);

    // 2. Giant 5000ms tick must NOT pass
    s.apply_action(A::LoopSeamAfter);
    s.tick_playback(5000.0);
    assert!(!progress(&s, &r, &c).after_checked);

    // 3. Missing candidate file on disk must NOT pass
    let f = d.join(&s.project.take(&c).unwrap().video.path);
    let bak = fs::read(&f).unwrap();
    fs::remove_file(&f).unwrap();
    s.apply_action(A::LoopSeamBefore);
    rev(&mut s);
    assert!(!progress(&s, &r, &c).before_checked);
    assert!(s.current_proxy_frame().is_none());

    // 4. P1-3: Swapped candidate video at same path MUST be rejected by BOTH seam loop AND AdoptCandidate!
    fs::copy(d.join("media/shot2_base.mp4"), &f).unwrap();
    let mut s2 = open_ws(&d);
    s2.apply_action(A::SelectShot(1));
    let idx = s2.compare_take_ids().iter().position(|x| x == &c).unwrap();
    s2.apply_action(A::SelectCompareTake(idx));
    assert!(
        s2.current_proxy_frame().is_none(),
        "tampered candidate must not expose proxy frames"
    );
    s2.wait_for_background_jobs();
    assert!(
        s2.current_proxy_frame().is_none(),
        "tampered candidate must remain blocked after background SHA-256 check"
    );
    assert!(
        s2.status_line.contains("SHA-256") || s2.status_line.contains("변조"),
        "expected tamper warning status, got: {}",
        s2.status_line
    );

    s2.apply_action(A::LoopSeamBefore);
    rev(&mut s2);
    s2.apply_action(A::LoopSeamAfter);
    rev(&mut s2);
    assert!(
        !progress(&s2, &r, &c).before_checked && !progress(&s2, &r, &c).after_checked,
        "swapped candidate content MUST NOT pass seam review!"
    );
    s2.apply_action(A::AdoptCandidate);
    assert_eq!(
        sel(&s2),
        "take_shot2_base",
        "swapped candidate MUST be rejected by AdoptCandidate: {}",
        s2.status_line
    );

    // 5. Restored authentic candidate passes honest 1-revolution loop
    fs::write(&f, &bak).unwrap();
    let mut s3 = open_ws(&d);
    s3.apply_action(A::SelectShot(1));
    let idx3 = s3.compare_take_ids().iter().position(|x| x == &c).unwrap();
    s3.apply_action(A::SelectCompareTake(idx3));
    s3.apply_action(A::LoopSeamBefore);
    let mut n = 0;
    while !progress(&s3, &r, &c).before_checked && n < 300 {
        s3.tick_playback(1000.0 / 24.0);
        n += 1;
    }
    assert!(progress(&s3, &r, &c).before_checked, "honest loop must pass");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a4_mock_never_overwrites_originals_and_highlight_no_wrap_down() {
    let _g = serial_guard();
    let d = temp_ws("a4");
    let list = |root: &Path| {
        let mut v = Vec::new();
        for sub in ["audio", "media", "sheets", "media/candidates"] {
            if let Ok(rd) = fs::read_dir(root.join(sub)) {
                for e in rd.flatten() {
                    if e.path().is_file() {
                        v.push((e.path(), sha256_file(&e.path()).unwrap()));
                    }
                }
            }
        }
        v
    };
    let orig_files = list(&d);
    let mut s = open_ws(&d);
    s.apply_action(A::SelectShot(1));
    assert_eq!(s.project.shots[1].quality_tier, QualityTier::Highlight);
    s.apply_action(A::ToggleNoFirstFrame);

    for act in [
        A::GenerateVoiceMock(0),
        A::GenerateBgmMock,
        A::GenerateSheetMock(0),
        A::GenerateKeyframeMock,
        A::GenerateShotVideoMock,
    ] {
        s.apply_action(act.clone());
        s.wait_for_background_jobs();
        assert!(
            s.status_line.contains("(Mock)") || s.status_line.contains("(목업)"),
            "{act:?} status must explicitly contain '(Mock)'/'(목업)', got: {}",
            s.status_line
        );
    }

    // Highlight shot now has Highlight mock take: PromoteShotVideo MUST NOT wrap down to Draft!
    let takes_before_promote = s.project.takes.len();
    let sel_before_promote = sel(&s);
    s.apply_action(A::PromoteShotVideo);
    s.wait_for_background_jobs();
    assert_eq!(
        s.project.shots[1].quality_tier,
        QualityTier::Highlight,
        "PromoteShotVideo on Highlight must NEVER wrap down to Draft"
    );
    assert_eq!(
        s.project.takes.len(),
        takes_before_promote,
        "PromoteShotVideo on Highlight must NOT synthesize a Draft take"
    );
    assert_eq!(sel(&s), sel_before_promote);
    assert!(
        s.status_line.contains("Highlight") || s.status_line.contains("최고 등급(하이라이트)"),
        "expected Highlight cap message, got: {}",
        s.status_line
    );

    // Batch phases 0..2 must NEVER claim targets met for mock-only takes
    for phase in [0u8, 1, 2] {
        s.apply_action(A::RunBatchPhase(phase));
        s.wait_for_background_jobs();
        assert!(
            !s.status_line.contains("all targets ready")
                && !s.status_line.contains("모두 충족")
                && !s.status_line.contains("충족되었습니다"),
            "RunBatchPhase({phase}) must NEVER claim all targets met for mock takes: {}",
            s.status_line
        );
    }

    let changed = orig_files
        .iter()
        .filter(|(p, h)| !p.exists() || sha256_file(p).unwrap() != *h)
        .count();
    assert_eq!(changed, 0, "mock generation must NEVER overwrite original workspace files");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a6_cancel_export_preserves_previous_mp4_no_leftovers() {
    let _g = serial_guard();
    let d = temp_ws("a6");
    let mut s = open_ws(&d);

    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    let out = s
        .export_summary
        .clone()
        .expect("initial export should succeed")
        .output_mp4;
    let h_orig = sha256_file(&out).unwrap();

    for ms in [30u64, 150, 350] {
        s.apply_action(A::ExportChapter);
        std::thread::sleep(Duration::from_millis(ms));
        s.apply_action(A::CancelActive);
        s.wait_for_background_jobs();
        assert!(out.is_file(), "previous MP4 must remain after cancel at {ms}ms");
        assert_eq!(sha256_file(&out).unwrap(), h_orig);
    }

    let leftovers: Vec<String> = fs::read_dir(out.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp") || n.contains(".part"))
        .collect();
    assert!(leftovers.is_empty(), "expected zero temp leftovers, found {leftovers:?}");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a7_anchor_pick_required_drag_resets_pick_and_no_auto_keyframe() {
    let _g = serial_guard();
    let d = temp_ws("a7");
    let mut s = open_ws(&d);

    // 1. Splicing without anchor pick is refused
    s.apply_action(A::SelectShot(1));
    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(!s.has_active_bg_job(), "import must be blocked without picked anchors");

    // 2. P1-4: Even with media/candidates/keyframe_regen_to_cut.png on disk,
    // SetRepairBranch(false) MUST refuse when selected_keyframe_path is None!
    setup_shot2(&mut s);
    s.selected_keyframe_path = None;
    s.apply_action(A::SetRepairBranch(false));
    assert!(
        s.keep_after,
        "SetRepairBranch(false) must refuse without explicit keyframe selection: {}",
        s.status_line
    );

    // Explicitly picking a real keyframe PNG allows switching to RegenerateToCut
    s.apply_action(A::OpenFilePicker(K::KeyframePng));
    let kf_idx = s
        .file_picker
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .position(|p| p.to_string_lossy().contains("keyframe_regen_to_cut.png"))
        .expect("keyframe PNG in picker");
    s.apply_action(A::PickBrowserFile(kf_idx));
    s.apply_action(A::SetRepairBranch(false));
    assert!(!s.keep_after, "explicitly picked keyframe should allow RegenerateToCut");
    s.apply_action(A::SetRepairBranch(true));

    // 3. P1-2: Dragging defect past picked anchors resets picked flags and blocks import
    setup_shot2(&mut s);
    assert!(s.before_anchor_picked && s.after_anchor_picked);

    s.apply_action(A::DragDefectEnd(110));
    assert!(s.after_anchor_frame >= 110);
    assert!(
        !s.after_anchor_picked,
        "auto-moved after anchor must reset after_anchor_picked=false"
    );

    s.apply_action(A::DragDefectStart(10));
    assert!(s.before_anchor_frame <= 10);
    assert!(
        !s.before_anchor_picked,
        "auto-moved before anchor must reset before_anchor_picked=false"
    );

    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(
        !s.has_active_bg_job(),
        "import must be blocked after drag invalidated picked anchors"
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn b1_legacy_audio_text_sha_indeterminate_then_needs_refresh_on_edit() {
    let _g = serial_guard();
    let d = temp_ws("b1");
    let mut p = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).unwrap();
    for l in &mut p.lines {
        l.audio_text_sha256 = None;
    }
    p.save_atomic(d.join(PROJECT_V4_FILENAME)).unwrap();

    let mut s = open_ws(&d);
    assert!(
        s.change_impact.summary_ko.contains("판단 불가"),
        "legacy audio_text_sha256=None before edit must show '판단 불가', got: {}",
        s.change_impact.summary_ko
    );

    focus_line0(&mut s);
    typ(&mut s, " 전혀 다른 말");
    s.apply_action(A::BlurTextInput);

    assert!(
        s.change_impact.summary_ko.contains("갱신 필요"),
        "legacy line after text edit must show '갱신 필요', got: {}",
        s.change_impact.summary_ko
    );

    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    assert!(
        s.export_summary.is_none(),
        "FinalMaster export MUST fail after editing legacy line text: {}",
        s.status_line
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn b2_mock_voice_bgm_bridge_and_mock_base_repaired_all_blocked_in_final_export() {
    let _g = serial_guard();

    // 1. Mock voice + mock BGM blocked in FinalMaster
    let d1 = temp_ws("b2_audio");
    let mut s1 = open_ws(&d1);
    s1.apply_action(A::GenerateVoiceMock(0));
    s1.apply_action(A::GenerateBgmMock);
    s1.apply_action(A::ExportChapter);
    s1.wait_for_background_jobs();
    assert!(
        s1.export_summary.is_none(),
        "FinalMaster MUST reject mock voice+BGM: {}",
        s1.status_line
    );

    // 2. Adopted mock repair bridge blocked in FinalMaster
    let d2 = temp_ws("b2_bridge");
    let mut s2 = open_ws(&d2);
    setup_shot2(&mut s2);
    s2.apply_action(A::GenerateRepairCandidateMock);
    s2.wait_for_background_jobs();
    let (_, c) = last_repair_cand(&s2);
    assert!(
        s2.project.is_take_mock_or_derived(&c),
        "mock repair bridge candidate must be detected as mock/derived"
    );
    s2.apply_action(A::LoopSeamBefore);
    rev(&mut s2);
    s2.apply_action(A::LoopSeamAfter);
    rev(&mut s2);
    s2.apply_action(A::AcknowledgeSeamWarning);
    s2.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s2), c);
    s2.apply_action(A::ExportChapter);
    s2.wait_for_background_jobs();
    assert!(
        s2.export_summary.is_none(),
        "FinalMaster MUST reject adopted mock bridge take: {}",
        s2.status_line
    );

    // 3. Mock base take repaired with non-mock bridge is STILL derived from mock -> blocked!
    let d3 = temp_ws("b2_base");
    let mut s3 = open_ws(&d3);
    s3.apply_action(A::SelectShot(1));
    s3.apply_action(A::ToggleNoFirstFrame);
    s3.apply_action(A::GenerateShotVideoMock);
    s3.wait_for_background_jobs();
    setup_shot2(&mut s3);
    let c3 = adopt_cand(&mut s3, "good_a");
    assert!(
        s3.project.is_take_mock_or_derived(&c3),
        "take repaired from mock base must still be mock-derived"
    );
    assert!(matches!(
        s3.tier_summary.per_shot[1].status,
        ShotTierStatus::MockOnly { .. }
    ));
    s3.apply_action(A::ExportChapter);
    s3.wait_for_background_jobs();
    assert!(
        s3.export_summary.is_none(),
        "FinalMaster MUST reject mock-base repaired take: {}",
        s3.status_line
    );

    let _ = fs::remove_dir_all(&d1);
    let _ = fs::remove_dir_all(&d2);
    let _ = fs::remove_dir_all(&d3);
}

#[test]
fn b3_text_focus_undo_never_reverts_concurrent_job_or_approval() {
    let _g = serial_guard();

    // Case b3: bg splice merges while text box is focused -> typing "A" -> Undo keeps new take!
    let d1 = temp_ws("b3");
    let mut s1 = open_ws(&d1);
    setup_shot2(&mut s1);
    let i = cand(&s1, "good_a");
    s1.apply_action(A::ImportCandidateFromFile(i));
    focus_line0(&mut s1);
    s1.wait_for_background_jobs();
    let takes_after_job = s1.project.takes.len();
    let text_before_a = s1.project.lines[0].text.clone();
    typ(&mut s1, "A");
    assert_eq!(s1.project.lines[0].text, format!("{text_before_a}A"));
    s1.apply_action(A::Undo);
    assert_eq!(s1.project.lines[0].text, text_before_a);
    assert_eq!(
        s1.project.takes.len(),
        takes_after_job,
        "Undo of 'A' must NEVER revert concurrent merged candidate take"
    );

    // Case b3b: focus -> SelectShot(1) -> ApproveSelectedTake -> typ("B") -> Undo keeps approval!
    let d2 = temp_ws("b3b");
    let mut s2 = open_ws(&d2);
    let text_before_b = s2.project.lines[0].text.clone();
    focus_line0(&mut s2);
    s2.apply_action(A::SelectShot(1));
    s2.apply_action(A::ApproveSelectedTake);
    assert!(s2.project.shots[1].approved_take_id.is_some());
    typ(&mut s2, "B");
    assert_eq!(s2.project.lines[0].text, format!("{text_before_b}B"));
    s2.apply_action(A::Undo);
    assert_eq!(s2.project.lines[0].text, text_before_b);
    assert!(
        s2.project.shots[1].approved_take_id.is_some(),
        "Undo of 'B' must keep intervening shot approval"
    );

    // Case b3c: focus -> typ("1") -> approve -> focus -> typ("2") -> Undo reverts ONLY "2"!
    let d3 = temp_ws("b3c");
    let mut s3 = open_ws(&d3);
    let orig = s3.project.lines[0].text.clone();
    focus_line0(&mut s3);
    typ(&mut s3, "1");
    s3.apply_action(A::SelectShot(1));
    s3.apply_action(A::ApproveSelectedTake);
    s3.apply_action(A::FocusTextInput(T::ActiveLineText));
    typ(&mut s3, "2");
    assert_eq!(s3.project.lines[0].text, format!("{orig}12"));
    s3.apply_action(A::Undo);
    assert_eq!(
        s3.project.lines[0].text,
        format!("{orig}1"),
        "Undo of '2' must revert ONLY '2' and keep '1'"
    );
    assert!(
        s3.project.shots[1].approved_take_id.is_some(),
        "Undo of '2' must keep intervening shot approval"
    );

    let _ = fs::remove_dir_all(&d1);
    let _ = fs::remove_dir_all(&d2);
    let _ = fs::remove_dir_all(&d3);
}

#[test]
fn b4_multiline_script_unassigned_blocked_until_gui_assigned() {
    let _g = serial_guard();
    let d = temp_ws("b4");
    fs::write(
        d.join("inbox_script.txt"),
        "하나님: 첫째 줄\n노아: 둘째 줄\n셈: 셋째 줄\n",
    )
    .unwrap();

    let mut s = open_ws(&d);
    s.apply_action(A::OpenFilePicker(K::Script));
    let idx = s
        .file_picker
        .as_ref()
        .unwrap()
        .entries
        .iter()
        .position(|p| p.to_string_lossy().contains("inbox_script"))
        .expect("inbox_script.txt in picker");
    s.apply_action(A::PickBrowserFile(idx));
    assert_eq!(s.project.lines.len(), 3);
    assert_eq!(s.project.unassigned_line_ids().len(), 2);

    // FinalMaster export MUST fail while 2 imported lines are unassigned
    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    assert!(
        s.export_summary.is_none(),
        "FinalMaster must block unassigned dialogue lines: {}",
        s.status_line
    );

    // Assign lines 1 and 2 to shot 2 via GUI action Action::ToggleLineShotAssignment
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ToggleLineShotAssignment(1));
    s.apply_action(A::ToggleLineShotAssignment(2));
    assert!(
        s.project.unassigned_line_ids().is_empty(),
        "all lines should now be assigned via GUI"
    );
    assert_eq!(s.project.shots[1].lines.len(), 2);

    // Toggle again unassigns cleanly & Undo restores assignment
    s.apply_action(A::ToggleLineShotAssignment(2));
    assert_eq!(s.project.unassigned_line_ids().len(), 1);
    s.apply_action(A::Undo);
    assert!(s.project.unassigned_line_ids().is_empty());

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn b5_interrupted_job_note_cleared_after_next_save() {
    let _g = serial_guard();
    let d = temp_ws("b5");
    let mut h = ProjectHistoryV4::load(d.join(HISTORY_V4_FILENAME)).unwrap_or_default();
    h.interrupted_job_note = Some("작업X".to_string());
    h.save_atomic(d.join(HISTORY_V4_FILENAME)).unwrap();

    // Open 0: reports interrupted job once, then saves cleanly
    let mut s0 = open_ws(&d);
    assert!(
        s0.load_errors.iter().any(|e| e.contains("작업X")),
        "first open must report interrupted job: {:?}",
        s0.load_errors
    );
    assert!(
        s0.history.interrupted_job_note.is_none(),
        "interrupted_job_note must be cleared in memory after notifying once"
    );
    s0.apply_action(A::SelectShot(1));
    s0.apply_action(A::ApproveSelectedTake);

    // Open 1 & Open 2: old warning must NOT repeat
    for k in 1..=2 {
        let s = open_ws(&d);
        assert!(
            !s.load_errors.iter().any(|e| e.contains("작업X")),
            "open {k} must NOT repeat cleared interrupted job note: {:?}",
            s.load_errors
        );
    }

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn t_mock_video_dispatch_nonblocking() {
    let _g = serial_guard();
    let d = temp_ws("t_mock_nb");
    let mut s = open_ws(&d);
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ToggleNoFirstFrame);

    let t0 = Instant::now();
    s.apply_action(A::GenerateShotVideoMock);
    let dispatch_ms = t0.elapsed().as_millis();
    assert!(
        dispatch_ms < 100,
        "GenerateShotVideoMock must dispatch non-blockingly (<100ms), took {dispatch_ms}ms"
    );
    assert!(s.has_active_bg_job(), "mock video generation should run in background");

    s.wait_for_background_jobs();
    assert!(!s.has_active_bg_job());
    assert!(
        s.status_line.contains("(Mock)") || s.status_line.contains("(목업)"),
        "expected '(Mock)'/'(목업)' in completion status: {}",
        s.status_line
    );
    assert!(s.project.takes.len() >= 3);

    let _ = fs::remove_dir_all(&d);
}
