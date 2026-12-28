//! Formal R6 audit GUI regression suite (`P0-1..5` + BGM-only mock FinalMaster gate).
//!
//! Converts every R6 repro scenario (`c1`, `c2`, `c3`, `c7`, `c9`, `c10`, BGM-only mock, P0-2
//! unreferenced candidate overwrite protection) into strict `assert!` tests built on
//! `std::env::temp_dir()` (`TMPDIR`) + `vcue_core::create_gen09_sample_project`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::create_gen09_sample_project;
use vcue_core::{export_v4_chapter, validate_chapter_line_timings};
use vcue_gui::{WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, FilePickerKind as K, TextInputTarget as T};
use vcue_model::{sha256_file, ProjectV4, ShotLineRef, ShotTierStatus, PROJECT_V4_FILENAME};

static R6_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    R6_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_ws_with_parent(tag: &str) -> (PathBuf, PathBuf) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let parent = base.join(format!("vcue_audit_r6_{tag}_{}_{}", std::process::id(), nanos));
    let ws = parent.join("ws");
    fs::create_dir_all(&ws).expect("create temp workspace dir");
    create_gen09_sample_project(&ws).expect("create gen09 sample project");
    (parent, ws)
}

fn open_ws(d: &Path) -> S {
    let mut s = S::load_workspace(Some(d));
    s.use_null_audio_backend();
    s
}

fn sel(s: &S) -> String {
    s.current_shot()
        .and_then(|sh| sh.selected_take_id.clone())
        .expect("selected_take_id")
}

fn pick_matching(s: &mut S, kind: K, predicate: impl Fn(&Path) -> bool) {
    s.apply_action(A::OpenFilePicker(kind));
    let entries = s
        .file_picker
        .as_ref()
        .expect("file picker opened")
        .entries
        .clone();
    let idx = entries
        .iter()
        .position(|p| predicate(p))
        .unwrap_or_else(|| panic!("no picker entry matched in {entries:?}"));
    s.apply_action(A::PickBrowserFile(idx));
    s.wait_for_background_jobs();
}

fn pick_name(s: &mut S, kind: K, needle: &str) {
    pick_matching(s, kind, |p| p.to_string_lossy().contains(needle));
}

fn focus_line0(s: &mut S) {
    s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(A::SelectLine(0));
    s.apply_action(A::FocusTextInput(T::ActiveLineText));
}

fn export_final(s: &mut S) {
    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
}

fn export_draft(s: &mut S) {
    s.apply_action(A::ExportDraftPreview);
    s.wait_for_background_jobs();
}

#[test]
fn c1_multiline_assign_auto_offset_and_overlap_or_overflow_blocked_in_final() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c1");
    fs::write(
        d.join("inbox_script.txt"),
        "하나님: 첫째 줄\n노아: 둘째 줄\n셈: 셋째 줄\n",
    )
    .expect("write script");
    let src_wav = d.join("audio/line_god_01.wav");
    for n in ["v1", "v2", "v3"] {
        fs::copy(&src_wav, d.join(format!("audio/{n}.wav"))).expect("copy voice wav");
    }

    let mut s = open_ws(&d);
    pick_name(&mut s, K::Script, "inbox_script.txt");
    assert_eq!(s.project.lines.len(), 3);

    // Unassigned lines must block FinalMaster export
    export_final(&mut s);
    assert!(
        s.export_summary.is_none(),
        "unassigned lines must block FinalMaster: {}",
        s.status_line
    );

    // Assigning lines 1 & 2 to shot0 must auto-place them at non-zero sequential offsets
    s.apply_action(A::SelectShot(0));
    s.apply_action(A::ToggleLineShotAssignment(1));
    s.apply_action(A::ToggleLineShotAssignment(2));
    assert_eq!(s.project.shots[0].lines.len(), 3);
    let off0 = s.project.shots[0].lines[0].offset_frames;
    let off1 = s.project.shots[0].lines[1].offset_frames;
    let off2 = s.project.shots[0].lines[2].offset_frames;
    assert!(
        off1 > off0 && off1 > 0,
        "line 1 should get non-zero offset > line 0 ({off0}), got {off1}"
    );
    assert!(
        off2 > off1,
        "line 2 should get sequential offset > line 1 ({off1}), got {off2}"
    );

    // Attach real WAVs to all 3 lines -> total duration overflows shot0
    for (i, name) in ["v1.wav", "v2.wav", "v3.wav"].iter().enumerate() {
        s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
        s.apply_action(A::SelectLine(i));
        pick_name(&mut s, K::VoiceWav, name);
    }
    assert!(
        !s.line_timing_violations.is_empty(),
        "expected timing violations for 3 long lines on shot0"
    );
    assert!(!validate_chapter_line_timings(&d, &s.project).is_empty());

    // FinalMaster must strictly block overflow/overlap
    export_final(&mut s);
    assert!(
        s.export_summary.is_none(),
        "3 overflowing/overlapping lines must block FinalMaster: {}",
        s.status_line
    );

    // Action::NudgeShotLineOffset adjusts offset cleanly and supports Undo
    let shot0_dur = s.project.shots[0].duration_frames;
    let cur_off1 = s.project.shots[0].lines[1].offset_frames;
    let expected_nudged = (cur_off1 as i64 - 6).clamp(0, shot0_dur as i64) as u32;
    s.apply_action(A::NudgeShotLineOffset(1, -6));
    assert_eq!(s.project.shots[0].lines[1].offset_frames, expected_nudged);

    // Undo restores previous offset of line 1
    s.apply_action(A::Undo);
    assert_eq!(s.project.shots[0].lines[1].offset_frames, cur_off1);

    // Large negative nudge clamps cleanly to 0
    s.apply_action(A::NudgeShotLineOffset(0, -1000));
    assert_eq!(s.project.shots[0].lines[0].offset_frames, 0);

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn c2_external_same_name_voice_preserves_original_wav() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c2");
    let orig_wav = d.join("audio/line_god_01.wav");
    let orig_sha = sha256_file(&orig_wav).expect("orig wav sha");

    let ext_wav = parent.join("line_god_01.wav");
    fs::copy(d.join("audio/bgm_covenant.wav"), &ext_wav).expect("create external same-name wav");
    let ext_sha = sha256_file(&ext_wav).expect("ext wav sha");
    assert_ne!(orig_sha, ext_sha);

    let mut s = open_ws(&d);
    s.apply_action(A::SelectTab(WorkbenchTab::Sound as usize));
    s.apply_action(A::SelectLine(0));
    pick_matching(&mut s, K::VoiceWav, |p| p == ext_wav);

    // Original workspace WAV must remain byte-for-byte untouched
    assert_eq!(
        sha256_file(&orig_wav).expect("orig wav sha after import"),
        orig_sha,
        "existing audio/line_god_01.wav was overwritten!"
    );

    let new_ref = s.project.lines[0]
        .audio
        .as_ref()
        .expect("line 0 audio ref");
    assert_ne!(new_ref.path, "audio/line_god_01.wav");
    assert!(
        new_ref.path.contains("_imp_") && new_ref.path.ends_with(".wav"),
        "expected unique _imp_ path, got {}",
        new_ref.path
    );
    assert_eq!(new_ref.sha256, ext_sha);
    assert_eq!(
        sha256_file(&d.join(&new_ref.path)).expect("imported wav sha"),
        ext_sha
    );

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn c3_text_edit_clears_stale_tts_text() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c3");
    let proj_path = d.join(PROJECT_V4_FILENAME);
    let mut p = ProjectV4::load(&proj_path).expect("load project");
    p.lines[0].tts_text = Some("옛 발음 원고".to_string());
    p.save_atomic(&proj_path).expect("save project");

    // 1. CommitText clears stale tts_text and marks audio stale
    let mut s = open_ws(&d);
    assert_eq!(s.project.lines[0].tts_text.as_deref(), Some("옛 발음 원고"));
    focus_line0(&mut s);
    s.apply_action(A::CommitText(" 새 대사".to_string()));
    assert_eq!(s.project.lines[0].tts_text, None);
    assert!(
        s.status_line.contains("tts_text"),
        "expected tts_text reset notice in status_line: {}",
        s.status_line
    );
    assert!(s.project.lines[0].is_audio_stale_for_text());
    s.apply_action(A::BlurTextInput);

    let disk = ProjectV4::load(&proj_path).expect("reload disk project");
    assert_eq!(disk.lines[0].tts_text, None);

    // 2. BackspaceText also clears stale tts_text
    let mut p2 = disk;
    p2.lines[0].tts_text = Some("다시 옛 발음 원고".to_string());
    p2.save_atomic(&proj_path).expect("save project");

    let mut s2 = open_ws(&d);
    focus_line0(&mut s2);
    s2.apply_action(A::BackspaceText);
    assert_eq!(s2.project.lines[0].tts_text, None);
    assert!(s2.project.lines[0].is_audio_stale_for_text());

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn c7_real_video_import_after_mock_is_not_mock_and_passes_final() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c7");
    let mut s = open_ws(&d);
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ToggleNoFirstFrame);

    // Generate mock shot video -> must be MockOnly with parent_take_id == None
    s.apply_action(A::GenerateShotVideoMock);
    s.wait_for_background_jobs();
    let mock_id = sel(&s);
    let mock_take = s.project.take(&mock_id).expect("mock take").clone();
    assert_eq!(mock_take.parent_take_id, None);
    assert!(s.project.is_take_mock_or_derived(&mock_id));

    // Re-importing the mock MP4 file must STILL be detected as mock (_mock_ filename)
    let mock_fname = PathBuf::from(&mock_take.video.path)
        .file_name()
        .expect("mock filename")
        .to_string_lossy()
        .into_owned();
    pick_name(&mut s, K::VideoMp4, &mock_fname);
    let reimp_id = sel(&s);
    assert_eq!(s.project.take(&reimp_id).unwrap().parent_take_id, None);
    assert!(
        s.project.is_take_mock_or_derived(&reimp_id),
        "re-imported mock video must remain mock"
    );
    assert!(matches!(
        s.tier_summary.per_shot[1].status,
        ShotTierStatus::MockOnly { .. }
    ));

    // Importing a real video over the mock take must NOT inherit parent_take_id or mock status
    fs::copy(d.join("media/shot2_base.mp4"), d.join("media/real_new.mp4"))
        .expect("copy real video");
    pick_name(&mut s, K::VideoMp4, "real_new.mp4");
    let real_id = sel(&s);
    let real_take = s.project.take(&real_id).expect("real take");
    assert_eq!(
        real_take.parent_take_id, None,
        "imported real take must have parent_take_id == None"
    );
    assert!(
        !s.project.is_take_mock_or_derived(&real_id),
        "real imported take must not be flagged as mock"
    );
    assert!(
        !matches!(
            s.tier_summary.per_shot[1].status,
            ShotTierStatus::MockOnly { .. }
        ),
        "shot1 tier must no longer be MockOnly: {:?}",
        s.tier_summary.per_shot[1].status
    );

    // FinalMaster export must now SUCCEED
    export_final(&mut s);
    let exp = s
        .export_summary
        .as_ref()
        .unwrap_or_else(|| panic!("FinalMaster should succeed after real import: {}", s.status_line));
    assert!(exp.verified_ok);

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn c9_external_same_name_video_twice_preserves_first_and_undo_exports_cleanly() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c9");
    fs::create_dir_all(d.join("media/takes")).expect("create takes dir");
    let ext_clip = parent.join("clip.mp4");

    // 1st external import of ../clip.mp4 (bytes of shot1_base.mp4)
    fs::copy(d.join("media/shot1_base.mp4"), &ext_clip).expect("copy first clip");
    let mut s = open_ws(&d);
    s.apply_action(A::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(A::SelectShot(1));
    pick_matching(&mut s, K::VideoMp4, |p| p == ext_clip);
    let t1 = sel(&s);
    let p1 = s.project.take(&t1).expect("t1").video.clone();
    s.apply_action(A::ApproveSelectedTake);

    // 2nd external import of ../clip.mp4 with DIFFERENT bytes (shot2_base.mp4)
    fs::copy(d.join("media/shot2_base.mp4"), &ext_clip).expect("overwrite external clip");
    let second_sha = sha256_file(&ext_clip).expect("second clip sha");
    assert_ne!(p1.sha256, second_sha);

    pick_matching(&mut s, K::VideoMp4, |p| p == ext_clip);
    let t2 = sel(&s);
    assert_ne!(t2, t1);
    let p2 = s.project.take(&t2).expect("t2").video.clone();
    assert_ne!(p2.path, p1.path);
    assert!(
        p2.path.contains("_imp_") && p2.path.ends_with(".mp4"),
        "expected unique _imp_ video path, got {}",
        p2.path
    );
    assert_eq!(p2.sha256, second_sha);

    // 1st take's file on disk MUST still match its recorded SHA-256
    assert_eq!(
        sha256_file(&d.join(&p1.path)).expect("first clip on disk"),
        p1.sha256,
        "first imported clip.mp4 was overwritten!"
    );

    // Undo restores t1 cleanly and FinalMaster export PASSES
    s.apply_action(A::Undo);
    assert_eq!(sel(&s), t1);
    export_final(&mut s);
    let exp = s
        .export_summary
        .as_ref()
        .unwrap_or_else(|| panic!("FinalMaster after Undo must pass: {}", s.status_line));
    assert!(exp.verified_ok);

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn c10_duplicate_line_across_shots_blocked_and_overlap_blocked() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("c10");
    let proj_path = d.join(PROJECT_V4_FILENAME);
    let mut p = ProjectV4::load(&proj_path).expect("load project");
    let mut l2 = p.lines[0].clone();
    l2.id = "line_b".to_string();
    p.lines.push(l2);
    p.save_atomic(&proj_path).expect("save project");

    // 1. Assign line_b to shot0 -> gets auto non-zero offset
    let mut s = open_ws(&d);
    s.apply_action(A::SelectShot(0));
    s.apply_action(A::ToggleLineShotAssignment(1));
    assert_eq!(s.project.shots[0].lines.len(), 2);
    assert!(s.project.shots[0].lines[1].offset_frames > 0);

    // 2. Trying to also assign line_b to shot1 must be REFUSED
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ToggleLineShotAssignment(1));
    assert!(
        s.project.shots[1].lines.iter().all(|r| r.line_id != "line_b"),
        "duplicate cross-shot assignment must be refused"
    );
    assert!(
        s.status_line.to_ascii_lowercase().contains("already assigned")
            || s.status_line.contains("이미 다른 샷"),
        "expected duplicate assignment warning, got: {}",
        s.status_line
    );

    // 3. Manually injected cross-shot duplicate in vcue_project.json must block FinalMaster
    let mut p_dup = ProjectV4::load(&proj_path).expect("load project");
    p_dup.shots[1].lines.push(ShotLineRef {
        line_id: "line_b".to_string(),
        offset_frames: 0,
    });
    p_dup.save_atomic(&proj_path).expect("save dup project");

    let mut s_dup = open_ws(&d);
    assert!(!s_dup.line_timing_violations.is_empty());
    export_final(&mut s_dup);
    assert!(
        s_dup.export_summary.is_none(),
        "duplicate line across shots must block FinalMaster: {}",
        s_dup.status_line
    );

    // 4. Manually injected in-shot overlap (offset 0 + offset 0) must block FinalMaster
    let mut p_ov = ProjectV4::load(&proj_path).expect("load project");
    p_ov.shots[1].lines.retain(|r| r.line_id != "line_b");
    p_ov.shots[0].lines[1].offset_frames = 0;
    p_ov.save_atomic(&proj_path).expect("save overlap project");

    let mut s_ov = open_ws(&d);
    assert!(!s_ov.line_timing_violations.is_empty());
    export_final(&mut s_ov);
    assert!(
        s_ov.export_summary.is_none(),
        "overlapping voice lines in same shot must block FinalMaster: {}",
        s_ov.status_line
    );

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn r6_bgm_only_mock_blocked_in_final_master() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("bgm_mock");
    let mut s = open_ws(&d);

    // Replace only BGM with mock BGM (video & voice remain real)
    s.apply_action(A::GenerateBgmMock);
    assert!(
        s.project
            .chapter
            .bgm_regions
            .iter()
            .any(|r| r.audio.path.contains("/mock/")),
        "expected mock BGM path"
    );

    // FinalMaster must strictly block mock BGM
    export_final(&mut s);
    assert!(
        s.export_summary.is_none(),
        "BGM-only mock must be blocked in FinalMaster: {}",
        s.status_line
    );

    // DraftPreview must remain allowed
    export_draft(&mut s);
    let draft = s
        .export_summary
        .as_ref()
        .unwrap_or_else(|| panic!("DraftPreview should allow mock BGM: {}", s.status_line));
    assert!(draft.verified_ok);

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn r6_p0_2_export_refuses_existing_unreferenced_candidate_file() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("p0_2");
    let project = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).expect("load project");
    let cand_path = d.join("media/candidates/cand_bridge_good_a.mp4");
    let orig_sha = sha256_file(&cand_path).expect("candidate sha");

    let res = export_v4_chapter(&d, &project, &cand_path);
    assert!(
        res.is_err(),
        "export targeting existing unreferenced candidate file must fail"
    );
    assert_eq!(
        sha256_file(&cand_path).expect("candidate sha after refused export"),
        orig_sha,
        "unreferenced candidate file must remain completely intact"
    );

    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn r6_file_picker_prioritizes_workspace_over_crowded_parent_dir() {
    let _g = serial_guard();
    let (parent, d) = temp_ws_with_parent("picker_prio");
    for i in 0..60 {
        fs::write(
            parent.join(format!("000_dummy_{i:02}.txt")),
            format!("dummy {i}\n"),
        )
        .expect("write parent dummy txt");
    }
    fs::create_dir_all(d.join("scripts")).expect("create scripts dir");
    let ws_script = d.join("scripts/zzz_ws_script.txt");
    fs::write(&ws_script, "하나님: 워크스페이스 대본\n노아: 우선 노출 확인\n")
        .expect("write workspace script");

    let mut s = open_ws(&d);
    s.apply_action(A::OpenFilePicker(K::Script));
    let entries = s
        .file_picker
        .as_ref()
        .expect("file picker opened")
        .entries
        .clone();
    let ws_idx = entries
        .iter()
        .position(|p| p == &ws_script)
        .expect("workspace scripts/zzz_ws_script.txt must appear even with 60 parent dummy files");
    if let Some(first_parent_idx) = entries
        .iter()
        .position(|p| p.parent() == Some(parent.as_path()))
    {
        assert!(
            ws_idx < first_parent_idx,
            "workspace files must be listed before parent directory files"
        );
    }
    assert!(
        entries.len() <= 48,
        "parent fill must respect 48-entry cap when workspace has fewer than 48 files, got {}",
        entries.len()
    );

    s.apply_action(A::PickBrowserFile(ws_idx));
    assert_eq!(s.project.lines.len(), 2);
    assert_eq!(s.project.lines[0].text, "워크스페이스 대본");

    let _ = fs::remove_dir_all(&parent);
}
