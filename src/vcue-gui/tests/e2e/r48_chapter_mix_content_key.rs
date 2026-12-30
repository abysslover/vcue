//! R48 regression tests (`0.0.24` P1 + `0.0.26` P2 keyed atomic chapter mix WAV):
//! 1. Verifies that chapter audio mix cache uses a content-addressed key derived from
//!    `collect_chapter_audio_mix_inputs()` so all timeline/audio edits remix and match a fresh
//!    window, while title/take-only external saves reuse the cached WAV.
//! 2. Verifies on a >30s chapter (async `ChapterMixWorker` path) that `Play A -> +120f -> Play B
//!    (while mixing) -> Undo -> Play` keeps A intact both after B finishes and on a subsequent
//!    Play press, matching a freshly opened window hash, and cleans up stale keyed WAV files.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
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

fn preview_audio_dir(ws: &Path) -> PathBuf {
    ws.join("work").join("preview_audio")
}

fn wait_for_chapter_mix_ready(s: &mut WorkbenchState, timeout: Duration) -> PathBuf {
    let deadline = Instant::now() + timeout;
    loop {
        s.poll_background_tasks();
        if !s.has_pending_async_ui() {
            if let Some(p) = s.audio_player.loaded_wav_path() {
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("chapter_bgm_preview_mix_"))
                    && p.is_file()
                {
                    return p.to_path_buf();
                }
            }
            if let Some(ref p) = s.bgm_ui.chapter_mix_path {
                if p.is_file() {
                    return p.clone();
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for chapter mix; status='{}', path={:?}",
            s.status_line,
            s.bgm_ui.chapter_mix_path
        );
        thread::sleep(Duration::from_millis(15));
    }
}

fn fresh_window_mix_sha(ws: &Path) -> String {
    let _ = fs::remove_dir_all(preview_audio_dir(ws));
    let mut fresh = WorkbenchState::load_workspace_with_lang(Some(ws), Some("en"));
    fresh.use_null_audio_backend();
    fresh.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    fresh.apply_action(Action::PlayChapterAudioAt(0.0));
    let mix = wait_for_chapter_mix_ready(&mut fresh, Duration::from_secs(15));
    sha256_file(&mix).expect("sha fresh mix")
}

fn play_and_sha(s: &mut WorkbenchState) -> String {
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    let mix = wait_for_chapter_mix_ready(s, Duration::from_secs(15));
    sha256_file(&mix).expect("sha live mix")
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
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("all_cases");
    create_gen09_sample_project(&ws).expect("sample");

    // Seed a second BGM candidate so we can test BGM switching too.
    let alt_bgm_src = ws.join("alt_bgm_src.wav");
    write_alt_bgm_wav(&alt_bgm_src);
    {
        let (mut p, mut h) = load_v4_workspace(&ws).expect("load");
        import_chapter_bgm_candidate(
            &ws,
            &mut p,
            &mut h,
            &alt_bgm_src,
            "Alt BGM",
            42,
            "test",
            "alt bgm",
            2,
        )
        .expect("import alt bgm");
        save_v4_workspace_pair(&ws, &p, &h).expect("save alt bgm");
    }

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.use_null_audio_backend();
    s.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));
    let sha0 = play_and_sha(&mut s);
    let key0 = s.bgm_ui.chapter_mix_input_key.clone().expect("key0");
    let path0 = s.bgm_ui.chapter_mix_path.clone().expect("path0");
    assert!(
        path0
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == format!("chapter_bgm_preview_mix_{}.wav", &key0[..12])),
        "chapter mix path must include 12-char input key prefix, got {}",
        path0.display()
    );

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
    fs::write(&path0, sentinel).expect("write sentinel");
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    assert_eq!(
        fs::read(&path0).expect("read sentinel"),
        sentinel,
        "cache hit on title/take-only save must NOT remix WAV"
    );
    // Restore real mix file before remix tests.
    s.bgm_ui.chapter_mix_input_key = None;
    let _ = play_and_sha(&mut s);

    // 1. Shot duration +120f (in GUI) -> remixes & matches fresh window!
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::AdjustShotDuration(120));
    let sha1 = play_and_sha(&mut s);
    assert_ne!(sha1, sha0, "duration +120f must remix");
    assert_eq!(
        sha1,
        fresh_window_mix_sha(&ws),
        "duration +120f mix must match fresh window"
    );

    // 7. Undo (reverts duration +120f) -> remixes back to sha0!
    s.apply_action(Action::Undo);
    let sha_undo = play_and_sha(&mut s);
    assert_eq!(sha_undo, sha0, "Undo must remix back to original audio");

    // 2. Shot moved down (in GUI) -> remixes & matches fresh window!
    s.apply_action(Action::MoveShotDown(0));
    let sha2 = play_and_sha(&mut s);
    assert_ne!(sha2, sha0, "MoveShotDown must remix");
    assert_eq!(
        sha2,
        fresh_window_mix_sha(&ws),
        "MoveShotDown mix must match fresh window"
    );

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
    let sha6 = play_and_sha(&mut s);
    assert_ne!(sha6, sha2, "NudgeShotLineOffset must remix");
    assert_eq!(
        sha6,
        fresh_window_mix_sha(&ws),
        "NudgeShotLineOffset mix must match fresh window"
    );

    // 8. BGM candidate changed (in GUI) -> remixes & matches fresh window!
    let alt_idx = s.project.chapter.bgm_candidates.len() - 1;
    s.apply_action(Action::SelectMainBgmCandidate(alt_idx));
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load bgm");
        p.chapter.bgm_regions.clear();
        save_v4_workspace_pair(&ws, &p, &h).expect("save clear regions");
    }
    assert!(s.poll_external_disk_changes());
    let sha8 = play_and_sha(&mut s);
    assert_eq!(
        sha8,
        fresh_window_mix_sha(&ws),
        "BGM candidate change must match fresh window"
    );

    // 4. External save: shot duration changed -> remixes & matches fresh window!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load ext dur");
        let s0 = p.chapter.shot_ids[0].clone();
        p.shot_mut(&s0).unwrap().duration_frames += 72;
        save_v4_workspace_pair(&ws, &p, &h).expect("save ext dur");
    }
    assert!(s.poll_external_disk_changes());
    let sha4 = play_and_sha(&mut s);
    assert_ne!(sha4, sha8, "external duration change must remix");
    assert_eq!(
        sha4,
        fresh_window_mix_sha(&ws),
        "external duration mix must match fresh window"
    );

    // 5. External save: shot order swapped -> remixes & matches fresh window!
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load ext order");
        p.chapter.shot_ids.reverse();
        save_v4_workspace_pair(&ws, &p, &h).expect("save ext order");
    }
    assert!(s.poll_external_disk_changes());
    let sha5 = play_and_sha(&mut s);
    assert_ne!(sha5, sha4, "external shot order change must remix");
    assert_eq!(
        sha5,
        fresh_window_mix_sha(&ws),
        "external order mix must match fresh window"
    );

    // 3. Shot deleted (in GUI) -> remixes & matches fresh window!
    let del_idx = s
        .project
        .chapter
        .shot_ids
        .iter()
        .position(|sid| s.project.shot(sid).unwrap().lines.is_empty())
        .expect("empty-line shot to delete");
    s.apply_action(Action::DeleteShot(del_idx));
    let sha3 = play_and_sha(&mut s);
    assert_ne!(sha3, sha5, "DeleteShot must remix");
    assert_eq!(
        sha3,
        fresh_window_mix_sha(&ws),
        "DeleteShot mix must match fresh window"
    );

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn r48_async_undo_during_mix_preserves_original_audio_and_cleans_stale_files() {
    let _env_read = crate::common::env_read_guard();
    let ws = temp_ws("async_undo_race");
    create_gen09_sample_project(&ws).expect("sample");

    // Extend chapter well past 30 seconds (>45s at 24fps) so PlayChapterAudioAt takes the real
    // asynchronous `ChapterMixWorker` path rather than the synchronous short-chapter path.
    {
        let (mut p, h) = load_v4_workspace(&ws).expect("load");
        let s0 = p.chapter.shot_ids[0].clone();
        p.shot_mut(&s0).unwrap().duration_frames = 1080; // 45s on shot 0 alone
        save_v4_workspace_pair(&ws, &p, &h).expect("save long chapter");
    }

    // Reference hashes from freshly opened windows for state A (baseline) and state B (+120f).
    let fresh_sha_a = fresh_window_mix_sha(&ws);

    let mut s = WorkbenchState::load_workspace_with_lang(Some(&ws), Some("en"));
    s.use_null_audio_backend();
    s.apply_action(Action::SelectTab(WorkbenchTab::Sound as usize));

    // Step 1: Play A asynchronously and verify it matches fresh_sha_a.
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    assert!(
        s.has_pending_async_ui(),
        ">30s chapter MUST take async ChapterMixWorker path"
    );
    let mix_a = wait_for_chapter_mix_ready(&mut s, Duration::from_secs(15));
    let key_a = s.bgm_ui.chapter_mix_input_key.clone().expect("key_a");
    assert_eq!(
        sha256_file(&mix_a).expect("sha mix_a"),
        fresh_sha_a,
        "initial async A mix must match fresh window"
    );

    // Step 2: Edit shot duration +120f (state B) and start async mixing B.
    s.apply_action(Action::SelectShot(0));
    s.apply_action(Action::AdjustShotDuration(120));
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    assert!(
        s.has_pending_async_ui(),
        "state B (>30s) MUST start async ChapterMixWorker"
    );

    // Step 3: While B is actively mixing in the background worker, Undo back to A and Play A!
    thread::sleep(Duration::from_millis(15));
    s.apply_action(Action::Undo);
    s.apply_action(Action::PlayChapterAudioAt(0.0));

    // Wait long enough for B's background thread to finish completely, polling regularly.
    let settle_until = Instant::now() + Duration::from_millis(700);
    while Instant::now() < settle_until {
        s.poll_background_tasks();
        thread::sleep(Duration::from_millis(20));
    }

    // After B finishes, loaded audio MUST still be A (matching fresh_sha_a), NOT B!
    let loaded_after_b = s
        .audio_player
        .loaded_wav_path()
        .expect("loaded wav after B finished");
    assert_eq!(
        s.bgm_ui.chapter_mix_input_key.as_deref(),
        Some(key_a.as_str()),
        "input key must remain A after cancelled B worker finishes"
    );
    assert_eq!(
        sha256_file(&loaded_after_b).expect("sha loaded_after_b"),
        fresh_sha_a,
        "loaded audio after B finishes must match fresh window hash for A"
    );

    // Step 4: Press PlayChapterAudioAt one more time -> MUST still play A (fresh_sha_a)!
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    let mix_again = wait_for_chapter_mix_ready(&mut s, Duration::from_secs(15));
    assert_eq!(
        sha256_file(&mix_again).expect("sha mix_again"),
        fresh_sha_a,
        "subsequent Play press must still match fresh window hash for A"
    );

    // Step 5: Undo during async B WITHOUT pressing Play immediately -> B result must be dropped
    // and next Play must still match A.
    s.apply_action(Action::AdjustShotDuration(120));
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    assert!(s.has_pending_async_ui());
    thread::sleep(Duration::from_millis(15));
    s.apply_action(Action::Undo);
    let settle2 = Instant::now() + Duration::from_millis(700);
    while Instant::now() < settle2 {
        s.poll_background_tasks();
        thread::sleep(Duration::from_millis(20));
    }
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    let mix_after_undo2 = wait_for_chapter_mix_ready(&mut s, Duration::from_secs(15));
    assert_eq!(
        sha256_file(&mix_after_undo2).expect("sha mix_after_undo2"),
        fresh_sha_a,
        "Play after unattended B completion post-Undo must match fresh window hash for A"
    );

    // Step 6: Actually switch to B and let B complete -> must match fresh_sha_b and clean up old A WAV!
    s.apply_action(Action::AdjustShotDuration(120));
    s.apply_action(Action::PlayChapterAudioAt(0.0));
    let mix_b = wait_for_chapter_mix_ready(&mut s, Duration::from_secs(15));
    let sha_b = sha256_file(&mix_b).expect("sha mix_b");
    assert_ne!(sha_b, fresh_sha_a, "state B audio must differ from state A");

    let entries: Vec<String> = fs::read_dir(preview_audio_dir(&ws))
        .expect("read preview_audio")
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
        .collect();
    let mix_files: Vec<&String> = entries
        .iter()
        .filter(|n| n.starts_with("chapter_bgm_preview_mix") && n.ends_with(".wav"))
        .collect();
    let tmp_files: Vec<&String> = entries.iter().filter(|n| n.contains(".tmp.")).collect();
    assert_eq!(
        mix_files.len(),
        1,
        "stale chapter_bgm_preview_mix_*.wav files must be cleaned up; found: {entries:?}"
    );
    assert!(
        tmp_files.is_empty(),
        "no leftover temporary chapter mix files may remain; found: {entries:?}"
    );

    let fresh_sha_b = fresh_window_mix_sha(&ws);
    assert_eq!(
        sha_b, fresh_sha_b,
        "completed async B mix must match fresh window hash for B"
    );

    let _ = fs::remove_dir_all(&ws);
}
