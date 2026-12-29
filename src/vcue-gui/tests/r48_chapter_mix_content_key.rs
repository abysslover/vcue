//! R48 P1 regression test (`0.0.24` chapter audio mix cache key):
//! Verifies that chapter audio mix cache uses a content-addressed key derived from
//! `collect_chapter_audio_mix_inputs()` so:
//! - Remixes and matches a freshly opened window byte-for-byte after:
//!   1. Shot duration +120f (in GUI)
//!   2. Shot moved down (in GUI)
//!   3. Shot deleted (in GUI)
//!   4. Shot duration changed (external save)
//!   5. Shot order changed (external save)
//!   6. Line offset nudged (in GUI)
//!   7. Undo (in GUI)
//!   8. BGM candidate changed (in GUI)
//! - Does NOT remix (reuses existing cached WAV without rewriting) after:
//!   9. Shot title edited (external save)
//!  10. Queue registers a new video take (external save)

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vcue_audio::{write_wav_file, WavAudio, WavFormat};
use vcue_core::{
    create_gen09_sample_project, import_chapter_bgm_candidate, load_v4_workspace,
    save_v4_workspace_pair,
};
use vcue_gui::{WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Action;
use vcue_model::{sha256_file, FileRef, Take, TakeOrigin};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_ws(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_r48_chapter_key_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

fn mix_wav_path(ws: &Path) -> PathBuf {
    ws.join("work/preview_audio/chapter_bgm_preview_mix.wav")
}

fn fresh_window_mix_sha(ws: &Path) -> String {
    let mix = mix_wav_path(ws);
    let _ = fs::remove_file(&mix);
    let mut fresh = WorkbenchState::load_workspace_with_lang(Some(ws), Some("en"));
    fresh.use_null_audio_backend();
    fresh.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    fresh.apply_action(Action::PlayChapterAudioAt(0.0));
    sha256_file(&mix).expect("sha fresh mix")
}

fn play_and_sha(s: &mut WorkbenchState, ws: &Path) -> String {
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    sha256_file(&mix_wav_path(ws)).expect("sha live mix")
}

fn write_alt_bgm_wav(path: &Path) {
    let sr = 24_000usize;
    let samples: Vec<f32> = (0..(sr * 2))
        .map(|i| 0.25 * (2.0 * std::f32::consts::PI * 520.0 * (i as f32 / sr as f32)).sin())
        .collect();
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr as u32,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write alt bgm");
}

#[test]
fn r48_chapter_mix_content_key_remixes_on_all_timeline_audio_edits_and_skips_unrelated() {
    let ws = temp_ws("all_cases");
    create_gen09_sample_project(&ws).expect("sample");

    // Seed a second BGM candidate so we can test BGM switching too.
    let alt_bgm_src = ws.join("alt_bgm_src.wav");
    write_alt_bgm_wav(&alt_bgm_src);
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        import_chapter_bgm_candidate(&ws, &mut p, &mut h, &alt_bgm_src, "Alt BGM", 42, "test", "alt bgm", 2)
            .expect("import alt bgm");
        save_v4_workspace_pair(&ws, &p, &h).expect("save alt bgm");
    }

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.use_null_audio_backend();
    s.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    let sha0 = play_and_sha(&mut s, &ws);
    let key0 = s.bgm_ui.chapter_mix_input_key.clone().expect("key0");

    // 9 & 10 (no-remix checks): external title edit & queue video take MUST keep exact same key & not rewrite WAV!
    let sentinel = b"VCUE_CACHE_SENTINEL_MUST_NOT_REWRITE";
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load ext title");
        p.shots[0].title = "Renamed Shot Title Only".to_string();
        let src_rel = p.takes[0].video.path.clone();
        let q_rel = "media/tk_q_no_audio_change.mp4";
        fs::copy(ws.join(&src_rel), ws.join(q_rel)).expect("copy q");
        p.append_take(Take {
            id: "tk_q_no_audio_change".to_string(),
            shot_id: p.chapter.shot_ids[0].clone(),
            origin: TakeOrigin::Generated,
            video: FileRef::from_file(ws.join(q_rel), q_rel).expect("hash q"),
            in_frame: 0,
            frame_count: 108,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            quality_tier: None,
            first_frame_sha256: None,
        })
        .expect("append q");
        save_v4_workspace_pair(&ws, &p, &h).expect("save ext");
    }
    assert!(s.poll_external_disk_changes());
    assert_eq!(
        s.bgm_ui.chapter_mix_input_key.as_deref(),
        Some(key0.as_str()),
        "title/take-only external save must preserve chapter_mix_input_key"
    );
    fs::write(mix_wav_path(&ws), sentinel).expect("write sentinel");
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    assert_eq!(
        fs::read(mix_wav_path(&ws)).expect("read sentinel"),
        sentinel,
        "cache hit on title/take-only save must NOT remix WAV"
    );
    // Restore real mix file before remix tests.
    s.bgm_ui.chapter_mix_input_key = None;
    let _ = play_and_sha(&mut s, &ws);

    // 1. Shot duration +120f (in GUI) -> remixes & matches fresh window!
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::AdjustShotDuration(120));
    let sha1 = play_and_sha(&mut s, &ws);
    assert_ne!(sha1, sha0, "duration +120f must remix");
    assert_eq!(sha1, fresh_window_mix_sha(&ws), "duration +120f mix must match fresh window");

    // 7. Undo (reverts duration +120f) -> remixes back to sha0!
    s.apply_action(Action::Undo);
    let sha_undo = play_and_sha(&mut s, &ws);
    assert_eq!(sha_undo, sha0, "Undo must remix back to original audio");

    // 2. Shot moved down (in GUI) -> remixes & matches fresh window!
    s.apply_action(Action::MoveShotDown(0));
    let sha2 = play_and_sha(&mut s, &ws);
    assert_ne!(sha2, sha0, "MoveShotDown must remix");
    assert_eq!(sha2, fresh_window_mix_sha(&ws), "MoveShotDown mix must match fresh window");

    // 6. Line offset nudged (in GUI) -> remixes & matches fresh window!
    let shot_with_line = s
        .project
        .chapter
        .shot_ids
        .iter()
        .position(|sid| !s.project.shot(sid).unwrap().lines.is_empty())
        .expect("shot with line");
    s.apply_action(Action::SelectShot(shot_with_line));
    s.apply_action(Action::NudgeShotLineOffset(0, 12));
    let sha6 = play_and_sha(&mut s, &ws);
    assert_ne!(sha6, sha2, "NudgeShotLineOffset must remix");
    assert_eq!(sha6, fresh_window_mix_sha(&ws), "NudgeShotLineOffset mix must match fresh window");

    // 8. BGM candidate changed (in GUI) -> remixes & matches fresh window!
    let alt_idx = s.project.chapter.bgm_candidates.len() - 1;
    s.apply_action(Action::SelectMainBgmCandidate(alt_idx));
    // Clear bgm_regions so selected_bgm_candidate drives the chapter mix.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load bgm");
        p.chapter.bgm_regions.clear();
        save_v4_workspace_pair(&ws, &p, &h).expect("save clear regions");
    }
    assert!(s.poll_external_disk_changes());
    let sha8 = play_and_sha(&mut s, &ws);
    assert_eq!(sha8, fresh_window_mix_sha(&ws), "BGM candidate change must match fresh window");

    // 4. External save: shot duration changed -> remixes & matches fresh window!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load ext dur");
        let s0 = p.chapter.shot_ids[0].clone();
        p.shot_mut(&s0).unwrap().duration_frames += 72;
        save_v4_workspace_pair(&ws, &p, &h).expect("save ext dur");
    }
    assert!(s.poll_external_disk_changes());
    let sha4 = play_and_sha(&mut s, &ws);
    assert_ne!(sha4, sha8, "external duration change must remix");
    assert_eq!(sha4, fresh_window_mix_sha(&ws), "external duration mix must match fresh window");

    // 5. External save: shot order swapped -> remixes & matches fresh window!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load ext order");
        p.chapter.shot_ids.reverse();
        save_v4_workspace_pair(&ws, &p, &h).expect("save ext order");
    }
    assert!(s.poll_external_disk_changes());
    let sha5 = play_and_sha(&mut s, &ws);
    assert_ne!(sha5, sha4, "external shot order change must remix");
    assert_eq!(sha5, fresh_window_mix_sha(&ws), "external order mix must match fresh window");

    // 3. Shot deleted (in GUI) -> remixes & matches fresh window!
    let del_idx = s
        .project
        .chapter
        .shot_ids
        .iter()
        .position(|sid| s.project.shot(sid).unwrap().lines.is_empty())
        .expect("empty-line shot to delete");
    s.apply_action(Action::DeleteShot(del_idx));
    let sha3 = play_and_sha(&mut s, &ws);
    assert_ne!(sha3, sha5, "DeleteShot must remix");
    assert_eq!(sha3, fresh_window_mix_sha(&ws), "DeleteShot mix must match fresh window");

    let _ = fs::remove_dir_all(&ws);
}
