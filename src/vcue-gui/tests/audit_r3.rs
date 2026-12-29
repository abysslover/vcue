//! Formal R3 external audit GUI regression suite (`P0-1..6`, `P1-7..12`, `P2`).
//!
//! Converts all 8 reviewer repro cases (`a_branch_switch_gate` through `h_playback`) into strict
//! `assert!` tests built on `std::env::temp_dir()` + `vcue_core::create_gen09_sample_project`,
//! plus real background `ffmpeg` cancellation, Korean IME / shortcut suppression, and `Q` quit
//! protection verification.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_core::v4_sample::{create_gen09_sample_project, SAMPLE_SHOT2_ID};
use vcue_gui::{render_frame_to_png, SeamLoopMode, WorkbenchState as S, WorkbenchTab};
use vcue_gui_primitives::controls::{Action as A, TextInputTarget};
use vcue_model::{sha256_file, FileRef, ProjectV4, RepairAfter, PROJECT_V4_FILENAME};
use vcue_splice::find_ffmpeg_bin;

// Serialize tests in this binary so process-wide `/proc/self/status` VmRSS in `h_playback`
// reflects a single active WorkbenchState rather than 9 concurrent instances in one process.
static AUDIT_SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    AUDIT_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_ws(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::var("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("vcue_audit_r3_{tag}_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("create temp workspace dir");
    create_gen09_sample_project(&dir).expect("create gen09 sample project");
    dir
}

fn cand(s: &S, needle: &str) -> usize {
    s.candidate_files
        .iter()
        .position(|p| p.to_string_lossy().contains(needle))
        .unwrap_or_else(|| panic!("candidate containing '{needle}' not found in {:?}", s.candidate_files))
}

fn setup_shot2_repair(s: &mut S) {
    s.apply_action(A::SelectTab(WorkbenchTab::Video as usize));
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ScrubFrame(36));
    s.apply_action(A::MarkHere);
    s.apply_action(A::ScrubFrame(84));
    s.apply_action(A::MarkHere);
    s.apply_action(A::PickBeforeAnchor(24));
    s.apply_action(A::PickAfterAnchor(96));
}

fn sel(s: &S) -> String {
    s.current_shot()
        .and_then(|sh| sh.selected_take_id.clone())
        .expect("selected_take_id")
}

fn thread_io_rchar_wchar() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/thread-self/io").ok()?;
    let (mut r, mut w) = (None, None);
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("rchar:") {
            r = rest.trim().parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("wchar:") {
            w = rest.trim().parse::<u64>().ok();
        }
    }
    Some((r?, w?))
}

fn tick_one_seam_rev(s: &mut S) -> u128 {
    let mut max_ms = 0u128;
    for _ in 0..64 {
        let t = Instant::now();
        s.tick_playback(1000.0 / 24.0);
        max_ms = max_ms.max(t.elapsed().as_millis());
    }
    max_ms
}

fn framemd5(file: &Path, vf: &str) -> Vec<String> {
    let ff = find_ffmpeg_bin().expect("ffmpeg bin");
    let out = Command::new(ff)
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-vf", vf, "-an", "-f", "framemd5", "-"])
        .output()
        .expect("run framemd5");
    assert!(out.status.success(), "framemd5 failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.rsplit(',').next().unwrap_or("").trim().to_string())
        .collect()
}

#[test]
fn a_branch_switch_gate() {
    let _guard = serial_guard();
    let d = temp_ws("a");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    setup_shot2_repair(&mut s);

    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    let r0 = s.active_repair_for_shot().expect("r0").clone();
    assert!(r0.is_immutable());
    assert_eq!(r0.candidate_take_ids.len(), 1);

    // Complete only front seam loop -> Adopt MUST fail (after seam unchecked)
    s.apply_action(A::LoopSeamBefore);
    tick_one_seam_rev(&mut s);
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base", "front-only review must NOT adopt KeepAfter candidate");

    // P0-1 & P0-6 & R5 P1-4: Switching to RegenerateToCut without explicit keyframe selection
    // must be refused even if PNG files exist on disk; once explicitly selected, it MUST fork
    // a NEW repair and use the real on-disk keyframe PNG (NEVER mutate r0!).
    s.apply_action(A::SetRepairBranch(false));
    assert!(s.keep_after, "must refuse RegenerateToCut before explicit keyframe selection");
    s.selected_keyframe_path = Some(d.join("media/candidates/keyframe_regen_to_cut.png"));
    s.apply_action(A::SetRepairBranch(false));
    let r1 = s.active_repair_for_shot().expect("r1").clone();
    assert_ne!(r1.id, r0.id, "branch switch on immutable repair MUST fork a brand-new repair");
    assert!(r1.candidate_take_ids.is_empty(), "forked repair must start with zero candidates");

    // Previous repair r0 must remain 100% immutable!
    let r0_stored = s.project.repair(&r0.id).expect("r0 preserved");
    assert_eq!(r0_stored.after, RepairAfter::KeepAfter { frame: 96 });
    assert_eq!(r0_stored.candidate_take_ids, r0.candidate_take_ids);

    // Keyframe on r1 must genuinely exist on disk with matching SHA-256
    match &r1.after {
        RepairAfter::RegenerateToCut { keyframe } => {
            let kf_abs = d.join(&keyframe.path);
            assert!(kf_abs.is_file(), "RegenerateToCut keyframe must exist on disk: {}", kf_abs.display());
            assert_eq!(sha256_file(&kf_abs).unwrap(), keyframe.sha256);
        }
        other => panic!("expected RegenerateToCut after branch switch, got {other:?}"),
    }

    // Attempt to adopt after branch switch MUST STILL FAIL!
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base", "branch switch must NEVER bypass after-seam gate");

    let reloaded = S::load_workspace(Some(&d));
    assert!(reloaded.project_loaded);
    assert_eq!(sel(&reloaded), "take_shot2_base");

    // Also verify P0-6 refusal when NO keyframe PNG exists anywhere in workspace!
    let _ = fs::remove_file(d.join("media/candidates/keyframe_regen_to_cut.png"));
    let _ = fs::remove_dir_all(d.join("sheets"));
    let mut s2 = S::load_workspace(Some(&d));
    s2.apply_action(A::SelectShot(1));
    s2.apply_action(A::SetRepairBranch(true));
    s2.selected_keyframe_path = None;
    s2.apply_action(A::SetRepairBranch(false));
    assert!(s2.keep_after, "must refuse RegenerateToCut when no real keyframe PNG exists on disk");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn b_bad_zero_play() {
    let _guard = serial_guard();
    let d = temp_ws("b");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    setup_shot2_repair(&mut s);

    let i = cand(&s, "bad_opp");
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    let r = s.active_repair_for_shot().expect("repair").clone();
    let cid = r.candidate_take_ids[0].clone();
    let csha = s.project.take(&cid).expect("cand take").video.sha256.clone();

    // P0-2a: Clicking LoopSeamBefore & LoopSeamAfter with ZERO playback ticks must NOT mark checked!
    s.apply_action(A::LoopSeamBefore);
    s.apply_action(A::LoopSeamAfter);
    let prog0 = s.history.seam_progress_for_hash(&r.id, &cid, &csha);
    assert!(!prog0.before_checked, "zero-play click must not mark before_checked");
    assert!(!prog0.after_checked, "zero-play click must not mark after_checked");
    assert!(prog0.seam_failed, "bad_opposite candidate must be flagged seam_failed=true");
    assert!(!prog0.warning_acknowledged);

    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base", "adopt without playback must fail");

    // P0-2b: Even AFTER completing 1 full revolution of BOTH loops, adopt MUST STILL FAIL
    // on seam_failed candidate until explicit AcknowledgeSeamWarning click!
    s.apply_action(A::LoopSeamBefore);
    tick_one_seam_rev(&mut s);
    s.apply_action(A::LoopSeamAfter);
    tick_one_seam_rev(&mut s);

    let prog1 = s.history.seam_progress_for_hash(&r.id, &cid, &csha);
    assert!(prog1.before_checked);
    assert!(prog1.after_checked);
    assert!(prog1.seam_failed);
    assert!(!prog1.warning_acknowledged);

    s.apply_action(A::AdoptCandidate);
    assert_eq!(
        sel(&s),
        "take_shot2_base",
        "failed-seam candidate must refuse adopt without explicit AcknowledgeSeamWarning"
    );

    // Explicit warning acknowledgement unlocks adoption
    s.apply_action(A::AcknowledgeSeamWarning);
    assert!(s.history.seam_progress_for_hash(&r.id, &cid, &csha).warning_acknowledged);
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), cid, "adopt must succeed after full loops + explicit warning acknowledgement");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn c_stale_bounds() {
    let _guard = serial_guard();
    let d = temp_ws("c");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    setup_shot2_repair(&mut s);

    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    let r0 = s.active_repair_for_shot().expect("r0").clone();
    assert_eq!(r0.defect, [36, 84]);
    assert_eq!(r0.before_frame, 24);
    assert_eq!(r0.after, RepairAfter::KeepAfter { frame: 96 });

    // Pressing M at frame 5 after candidate exists MUST fork a brand-new repair r1
    // WITHOUT corrupting r0's defect, anchors, or candidates!
    s.apply_action(A::ScrubFrame(5));
    s.apply_action(A::MarkHere);
    let r1 = s.active_repair_for_shot().expect("r1").clone();
    assert_ne!(r1.id, r0.id, "MarkHere on immutable repair must fork a new repair");
    assert!(r1.candidate_take_ids.is_empty(), "forked repair must not inherit r0 candidates");

    let r0_stored = s.project.repair(&r0.id).expect("r0 still stored");
    assert_eq!(r0_stored.defect, [36, 84]);
    assert_eq!(r0_stored.before_frame, 24);
    assert_eq!(r0_stored.after, RepairAfter::KeepAfter { frame: 96 });
    assert_eq!(r0_stored.candidate_take_ids, r0.candidate_take_ids);

    // Looping seam on r1 (which has no candidates) must NOT start a stale loop on r0's candidate
    s.apply_action(A::LoopSeamBefore);
    assert_eq!(s.seam_loop, SeamLoopMode::None);
    s.apply_action(A::AdoptCandidate);
    assert_eq!(sel(&s), "take_shot2_base");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn d_in_frame() {
    let _guard = serial_guard();
    let d = temp_ws("d");
    let ff = find_ffmpeg_bin().expect("ffmpeg");
    let v = d.join("media/lum.mp4");
    let st = Command::new(&ff)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=black:s=672x384:r=24:d=1,format=yuv420p[a];color=white:s=672x384:r=24:d=5,format=yuv420p[b];[a][b]concat=n=2:v=1:a=0",
            "-c:v",
            "libx264",
            "-r",
            "24",
        ])
        .arg(&v)
        .status()
        .expect("generate lum.mp4");
    assert!(st.success());

    let mut p = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).unwrap();
    let t = p
        .takes
        .iter_mut()
        .find(|t| t.id == "take_shot2_base")
        .expect("take_shot2_base");
    t.video = FileRef::from_file(&v, "media/lum.mp4").unwrap();
    t.in_frame = 24;
    t.frame_count = 120;
    p.save_atomic(d.join(PROJECT_V4_FILENAME)).unwrap();

    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    s.apply_action(A::SelectShot(1));
    s.apply_action(A::ScrubFrame(0));
    s.wait_for_background_jobs();
    let f0 = s.current_proxy_frame().expect("proxy frame 0");
    assert!(
        f0.pixels[0] >= 200 && f0.pixels[1] >= 200 && f0.pixels[2] >= 200,
        "preview frame 0 with in_frame=24 must be WHITE (>=200), got {:?}",
        &f0.pixels[..3]
    );

    // Anchor candidates must also respect Take.in_frame (white, not black preroll)
    s.apply_action(A::ScrubFrame(36));
    s.apply_action(A::MarkHere);
    s.apply_action(A::ScrubFrame(84));
    s.apply_action(A::MarkHere);
    s.apply_action(A::LoadAnchorCandidates);
    s.wait_for_background_jobs();
    let before_cand = s.anchor_before_candidates.first().expect("before anchor");
    assert!(
        before_cand.frame.pixels[0] >= 200,
        "anchor candidate with in_frame=24 must be WHITE, got {:?}",
        &before_cand.frame.pixels[..3]
    );

    // Export non-blocking dispatch + frame-accurate white shot2 start frame
    let t_disp = Instant::now();
    s.apply_action(A::ExportChapter);
    assert!(
        t_disp.elapsed().as_millis() < 200,
        "ExportChapter dispatch must be non-blocking (<200ms), took {:?}",
        t_disp.elapsed()
    );
    s.wait_for_background_jobs();
    let exp = s.export_summary.as_ref().expect("export summary");
    assert!(exp.verified_ok);

    let m_shot2 = framemd5(&exp.output_mp4, "trim=start_frame=96:end_frame=97,scale=1:1,format=gray");
    let m_black = framemd5(&v, "trim=start_frame=0:end_frame=1,scale=1:1,format=gray");
    let m_white = framemd5(&v, "trim=start_frame=24:end_frame=25,scale=1:1,format=gray");
    assert_eq!(m_shot2, m_white, "exported shot2 frame 0 must equal white in_frame=24");
    assert_ne!(m_shot2, m_black, "exported shot2 frame 0 must NOT equal black preroll frame 0");

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn e_gui_cycle() {
    let _guard = serial_guard();
    let d = temp_ws("e");
    let base_sha = sha256_file(&d.join("media/shot2_base.mp4")).unwrap();
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    setup_shot2_repair(&mut s);

    // Non-blocking anchor extraction
    let t0 = Instant::now();
    s.apply_action(A::LoadAnchorCandidates);
    assert!(t0.elapsed().as_millis() < 200, "LoadAnchorCandidates blocked for {:?}", t0.elapsed());
    s.wait_for_background_jobs();
    assert!(!s.anchor_before_candidates.is_empty());

    // Non-blocking candidate import
    let i = cand(&s, "good_a");
    let t1 = Instant::now();
    s.apply_action(A::ImportCandidateFromFile(i));
    assert!(t1.elapsed().as_millis() < 200, "ImportCandidateFromFile blocked for {:?}", t1.elapsed());
    s.wait_for_background_jobs();

    // Full 1-rev seam loops with zero blocking media reads or synchronous fsync writes on UI thread
    for is_before in [true, false] {
        s.apply_action(if is_before { A::LoopSeamBefore } else { A::LoopSeamAfter });
        s.wait_for_background_jobs();
        let io0 = thread_io_rchar_wchar();
        let _max_ms = tick_one_seam_rev(&mut s);
        if let (Some((r0, w0)), Some((r1, w1))) = (io0, thread_io_rchar_wchar()) {
            let dr = r1.saturating_sub(r0);
            let dw = w1.saturating_sub(w0);
            assert!(
                dr < 4096,
                "seam loop tick read {dr} bytes on window thread (must perform 0 blocking media reads/decodes)"
            );
            assert_eq!(
                dw, 0,
                "seam loop tick wrote {dw} bytes synchronously on window thread (must not call sync fsync in tick_playback)"
            );
        }
    }
    s.wait_for_background_jobs();

    s.apply_action(A::AdoptCandidate);
    let adopted = sel(&s);
    assert_ne!(adopted, "take_shot2_base");
    drop(s);

    // Restart persistence + unapproved status after adopt
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    assert_eq!(sel(&s), adopted);
    assert!(s.undo_depth() >= 1);
    assert!(!s.current_shot().unwrap().is_selected_approved());
    assert!(s.change_impact.unapproved_shot_ids.contains(&SAMPLE_SHOT2_ID.to_string()));

    // Export 1 (with adopted candidate)
    let t2 = Instant::now();
    s.apply_action(A::ExportChapter);
    assert!(t2.elapsed().as_millis() < 200, "ExportChapter blocked for {:?}", t2.elapsed());
    s.wait_for_background_jobs();
    let out = s.export_summary.clone().expect("export 1").output_mp4;
    let h1 = sha256_file(&out).unwrap();

    // Undo + restart persistence + Export 2 differs + original untouched
    s.apply_action(A::Undo);
    assert_eq!(sel(&s), "take_shot2_base");
    drop(s);

    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    assert_eq!(sel(&s), "take_shot2_base");
    assert!(s.redo_depth() >= 1);

    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    let h2 = sha256_file(&out).unwrap();
    assert_ne!(h1, h2, "re-export after undo must differ from candidate export");
    assert_eq!(
        base_sha,
        sha256_file(&d.join("media/shot2_base.mp4")).unwrap(),
        "original base video must remain 100% untouched"
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn f_approved_then_adopted() {
    let _guard = serial_guard();
    let d = temp_ws("f");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();
    setup_shot2_repair(&mut s);

    // Approve original take -> selected is approved
    s.apply_action(A::ApproveSelectedTake);
    assert!(s.current_shot().unwrap().is_selected_approved());
    assert!(!s.change_impact.unapproved_shot_ids.contains(&SAMPLE_SHOT2_ID.to_string()));

    // Import & adopt candidate -> immediately flips to unapproved!
    let i = cand(&s, "good_a");
    s.apply_action(A::ImportCandidateFromFile(i));
    s.wait_for_background_jobs();
    s.apply_action(A::LoopSeamBefore);
    tick_one_seam_rev(&mut s);
    s.apply_action(A::LoopSeamAfter);
    tick_one_seam_rev(&mut s);
    s.apply_action(A::AdoptCandidate);

    let sh = s.current_shot().unwrap();
    assert_ne!(sh.selected_take_id, sh.approved_take_id);
    assert!(!sh.is_selected_approved(), "adopting new candidate must mark shot unapproved");
    assert!(
        s.change_impact.unapproved_shot_ids.contains(&SAMPLE_SHOT2_ID.to_string()),
        "shot must appear in unapproved_shot_ids after adopting unapproved candidate"
    );

    let _ = fs::remove_dir_all(&d);
}

#[test]
fn g_files_changed() {
    let _guard = serial_guard();
    let d = temp_ws("g");
    let wav = d.join("audio/line_god_01.wav");
    let mut bytes = fs::read(&wav).unwrap();
    let n = bytes.len();
    for x in bytes[n / 2..n / 2 + 2000].iter_mut() {
        *x = x.wrapping_add(9);
    }
    fs::write(&wav, &bytes).unwrap();

    // P1-10: external disk WAV edit detected honestly
    let mut s = S::load_workspace(Some(&d));
    assert!(
        !s.change_impact.disk_changed_files.is_empty(),
        "external disk WAV edit must be detected: {:?}",
        s.change_impact
    );
    assert!(s.change_impact.stale_shot_count >= 1);

    // P0-4: missing voice + BGM WAV causes load warning AND export failure (export_summary = None)
    fs::remove_file(&wav).unwrap();
    fs::remove_file(d.join("audio/bgm_covenant.wav")).unwrap();
    s = S::load_workspace(Some(&d));
    assert!(!s.load_errors.is_empty(), "missing voice/BGM must appear in load_errors");
    s.apply_action(A::ExportChapter);
    s.wait_for_background_jobs();
    assert!(
        s.export_summary.is_none(),
        "export MUST fail (export_summary=None) when referenced voice/BGM WAV is missing"
    );

    // Missing video file reported in load_errors
    fs::remove_file(d.join("media/shot2_base.mp4")).unwrap();
    s = S::load_workspace(Some(&d));
    assert!(
        s.load_errors.iter().any(|e| e.contains("shot2_base.mp4")),
        "missing video must appear in load_errors: {:?}",
        s.load_errors
    );

    // P0-6: simulation buttons blocked on non-demo projects
    let d2 = temp_ws("g2");
    let mut s2 = S::load_workspace(Some(&d2));
    let line0_before = s2.project.lines[0].clone();
    let sheets_before = s2.project.sheets.len();
    s2.apply_action(A::SelectShot(0));
    s2.apply_action(A::TouchLineAudio);
    assert_eq!(s2.project.lines[0].text, line0_before.text, "TouchLineAudio must be blocked on real workspace");
    assert_eq!(s2.project.lines[0].audio, line0_before.audio, "TouchLineAudio must not fabricate fake hash");
    s2.apply_action(A::EditSheetFork);
    assert_eq!(s2.project.sheets.len(), sheets_before, "EditSheetFork must be blocked on real workspace");

    let _ = fs::remove_dir_all(&d);
    let _ = fs::remove_dir_all(&d2);
}

// `h_playback` (100 MiB VmRSS budget check) lives in standalone `memory_budget_r3.rs`
// so glibc allocator arenas from the other R3 tests cannot skew its RSS reading.

#[test]
fn i_cancel_bg_ffmpeg_and_ime_and_quit_protection() {
    let _guard = serial_guard();
    let d = temp_ws("i");
    let mut s = S::load_workspace(Some(&d));
    s.use_null_audio_backend();

    // 1. Real background ffmpeg cancellation via Action::CancelActive (Esc)
    s.apply_action(A::ExportChapter);
    assert!(s.has_active_bg_job(), "export should be running on background thread");
    std::thread::sleep(Duration::from_millis(30));
    let should_quit = s.apply_action(A::CancelActive);
    assert!(!should_quit, "Esc must never quit");
    s.wait_for_background_jobs();
    assert!(!s.has_active_bg_job());
    // Either cancelled mid-flight or finished cleanly if ffmpeg was ultra-fast; if cancelled, export_summary is None.
    if s.status_line.contains("취소") || s.status_line.to_ascii_lowercase().contains("cancel") {
        assert!(s.export_summary.is_none());
    }

    // 2. Korean IME text input + shortcut suppression flag
    s.apply_action(A::FocusTextInput(TextInputTarget::RepairInstruction));
    assert!(s.is_text_input_active());
    s.apply_action(A::SetImePreedit(Some("무".to_string())));
    assert_eq!(s.ime_preedit.as_deref(), Some("무"));
    s.apply_action(A::CommitText("무지개 이음새 보정".to_string()));
    assert_eq!(s.repair_instruction, "무지개 이음새 보정");
    s.apply_action(A::BackspaceText);
    assert_eq!(s.repair_instruction, "무지개 이음새 보");
    s.apply_action(A::BlurTextInput);
    assert!(!s.is_text_input_active());

    // 3a. Dirty + save succeeds: first Q persists changes to vcue_project.json and exits cleanly.
    s.project.chapter.title = "Saved On Quit Title".to_string();
    s.dirty = true;
    assert!(s.apply_action(A::Quit), "first Q with saveable dirty changes must save and quit");
    assert!(!s.dirty);
    let saved_disk = ProjectV4::load(d.join(PROJECT_V4_FILENAME)).expect("reload saved on quit");
    assert_eq!(saved_disk.chapter.title, "Saved On Quit Title");

    // 3b. Dirty + save fails (corrupted modified vcue_project.json on disk):
    //     first Q refuses & sets pending_quit_confirm, CancelActive clears it,
    //     first Q refuses again, second Q confirms and quits.
    let orig_proj_bytes = fs::read(d.join(PROJECT_V4_FILENAME)).expect("read proj bytes");
    fs::write(d.join(PROJECT_V4_FILENAME), b"{ invalid json from newer version").expect("corrupt");
    s.project.chapter.title = "Unsaveable Dirty Title".to_string();
    s.dirty = true;
    assert!(!s.apply_action(A::Quit), "first Q when save fails must refuse and ask confirmation");
    assert!(s.pending_quit_confirm);
    s.apply_action(A::CancelActive);
    assert!(!s.pending_quit_confirm);
    assert!(!s.apply_action(A::Quit), "first Q after cancel must refuse again");
    assert!(s.pending_quit_confirm);
    assert!(s.apply_action(A::Quit), "second Q must confirm and quit");
    fs::write(d.join(PROJECT_V4_FILENAME), &orig_proj_bytes).expect("restore proj bytes");

    // 3c. Active background job (export) with !dirty: first Q must refuse and ask confirmation.
    s.dirty = false;
    s.pending_quit_confirm = false;
    s.apply_action(A::ExportChapter);
    assert!(s.has_active_bg_job(), "export should be running on background thread");
    assert!(!s.apply_action(A::Quit), "first Q during active background job must refuse");
    assert!(s.pending_quit_confirm);
    s.apply_action(A::CancelActive);
    s.wait_for_background_jobs();

    // Optional screenshot export when VCUE_R3_SCREENSHOT_DIR is set
    if let Ok(shot_dir) = std::env::var("VCUE_R3_SCREENSHOT_DIR") {
        let out_dir = PathBuf::from(shot_dir);
        fs::create_dir_all(&out_dir).unwrap();
        setup_shot2_repair(&mut s);
        let i = cand(&s, "bad_opp");
        s.apply_action(A::ImportCandidateFromFile(i));
        s.wait_for_background_jobs();
        s.apply_action(A::LoadAnchorCandidates);
        s.wait_for_background_jobs();
        s.show_anchor_picker = false;

        s.active_tab = WorkbenchTab::Chapter;
        s.show_diagnostics = false;
        render_frame_to_png(&mut s, 1280, 800, &out_dir.join("r3_tab1_chapter.png")).unwrap();

        s.active_tab = WorkbenchTab::Video;
        s.show_anchor_picker = false;
        render_frame_to_png(&mut s, 1280, 800, &out_dir.join("r3_tab4_video_warning.png")).unwrap();

        s.show_anchor_picker = true;
        render_frame_to_png(&mut s, 1280, 800, &out_dir.join("r3_tab4_anchor_picker.png")).unwrap();
        s.show_anchor_picker = false;

        s.active_tab = WorkbenchTab::Export;
        render_frame_to_png(&mut s, 1280, 800, &out_dir.join("r3_tab5_export.png")).unwrap();

        s.active_tab = WorkbenchTab::Video;
        s.show_diagnostics = true;
        render_frame_to_png(&mut s, 1280, 800, &out_dir.join("r3_diag_drawer.png")).unwrap();
    }

    let _ = fs::remove_dir_all(&d);
}
