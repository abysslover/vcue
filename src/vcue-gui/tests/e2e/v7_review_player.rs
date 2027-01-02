//! V7 Continuous Chapter Review Player ("이어 보기 화면") strict frame-exact verification:
//! - Burned-in bit-block RGB verification on real libx264 MP4s across shot boundaries (0 off-by-1!)
//! - Exact slow-motion integer stepping (`1/4x` and `1/8x`) with ZERO skipped frames
//! - Cross-shot inclusive range loop (2 full revolutions) with pixel-verified frame codes
//! - 3-shot fallback continuity (MP4 take -> First-Frame PNG -> Empty Slate)
//! - Standardized 0-based `Copy Ref` & `parse_review_ref` jump roundtrips
//! - Tab-switch and take-switch position persistence ("보던 자리 유지")

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLockWriteGuard;
use vcue_core::{
    attach_shot_first_frame, approve_shot_first_frame, save_v4_workspace_pair, ReviewLoopMode,
};
use vcue_gui::{render_frame_to_png, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{
    Chapter, FileRef, ProjectHistoryV4, ProjectV4, QualityTier, Shot, Take, TakeOrigin,
    SCHEMA_PROJECT_V4,
};
use vcue_splice::{find_ffmpeg_bin, synthesize_keyframe_png, RgbFrame, SynthTierStyle};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
fn serial_guard() -> RwLockWriteGuard<'static, ()> {
    crate::common::env_guard()
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!(
        "vcue_v7_review_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

/// Deterministic 11-bit block pattern burned directly into RGB24 pixels:
/// - Bits 0..2  : `shot_idx` (0..3)
/// - Bits 2..10 : `frame_num` (0..255)
/// - Bit  10    : even parity check bit over bits 0..10
///
/// Uses large high-contrast white `(250,250,250)` vs black `(10,10,10)` blocks so that
/// decoding recovers the EXACT `(shot_idx, frame_num)` even after yuv420p encoding and
/// 672x384 proxy rescaling with 100% reliability.
const SRC_W: u32 = 320;
const SRC_H: u32 = 180;
const NUM_BITS: usize = 11;

fn bit_block_bounds_norm(bit_idx: usize) -> (f32, f32, f32, f32) {
    let margin_x = 0.04;
    let total_w = 1.0 - 2.0 * margin_x;
    let slot_w = total_w / (NUM_BITS as f32);
    let x0 = margin_x + (bit_idx as f32) * slot_w + slot_w * 0.12;
    let x1 = margin_x + ((bit_idx + 1) as f32) * slot_w - slot_w * 0.12;
    (x0, 0.20, x1, 0.70)
}

fn encode_burned_in_mp4(path: &Path, shot_idx: u8, frame_count: u32, fps: u32) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir video parent");
    }
    let ffmpeg = find_ffmpeg_bin().expect("ffmpeg binary available");
    let mut child = Command::new(&ffmpeg)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &format!("{SRC_W}x{SRC_H}"),
            "-r",
            &fps.to_string(),
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "10",
            "-g",
            "4",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ffmpeg encoder");

    let mut stdin = child.stdin.take().expect("ffmpeg stdin");
    let mut frame_buf = vec![0u8; (SRC_W as usize) * (SRC_H as usize) * 3];

    for f in 0..frame_count {
        // Distinct neutral gray background per shot
        let bg = if shot_idx % 2 == 0 { 96u8 } else { 140u8 };
        frame_buf.fill(bg);

        let code: u16 = ((shot_idx as u16) & 0x3) | (((f as u16) & 0xFF) << 2);
        let parity: u16 = (code.count_ones() as u16) & 1;
        let payload = code | (parity << 10);

        for bit_idx in 0..NUM_BITS {
            let is_one = ((payload >> bit_idx) & 1) == 1;
            let val = if is_one { 250u8 } else { 10u8 };
            let (nx0, ny0, nx1, ny1) = bit_block_bounds_norm(bit_idx);
            let px0 = (nx0 * SRC_W as f32).round() as usize;
            let px1 = (nx1 * SRC_W as f32).round() as usize;
            let py0 = (ny0 * SRC_H as f32).round() as usize;
            let py1 = (ny1 * SRC_H as f32).round() as usize;
            for y in py0..py1.min(SRC_H as usize) {
                for x in px0..px1.min(SRC_W as usize) {
                    let off = (y * SRC_W as usize + x) * 3;
                    frame_buf[off] = val;
                    frame_buf[off + 1] = val;
                    frame_buf[off + 2] = val;
                }
            }
        }
        stdin.write_all(&frame_buf).expect("write raw RGB frame");
    }
    drop(stdin);

    let out = child.wait_with_output().expect("wait ffmpeg encoder");
    assert!(
        out.status.success(),
        "ffmpeg encode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Recover `(shot_idx, frame_num)` from the burned-in bit blocks of ANY decoded `RgbFrame`.
fn decode_burned_in_code(frame: &RgbFrame) -> (u8, u32) {
    let w = frame.width as f32;
    let h = frame.height as f32;
    let mut payload: u16 = 0;

    for bit_idx in 0..NUM_BITS {
        let (nx0, ny0, nx1, ny1) = bit_block_bounds_norm(bit_idx);
        let cx = (((nx0 + nx1) * 0.5) * w).round() as usize;
        let cy = (((ny0 + ny1) * 0.5) * h).round() as usize;
        // Average a 3x3 patch around center for extra robustness
        let mut sum: u32 = 0;
        let mut cnt: u32 = 0;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let px = (cx as i32 + dx).clamp(0, frame.width as i32 - 1) as usize;
                let py = (cy as i32 + dy).clamp(0, frame.height as i32 - 1) as usize;
                let off = (py * frame.width as usize + px) * 3;
                let lum = (frame.pixels[off] as u32
                    + frame.pixels[off + 1] as u32
                    + frame.pixels[off + 2] as u32)
                    / 3;
                sum += lum;
                cnt += 1;
            }
        }
        let avg = sum / cnt.max(1);
        assert!(
            !(80..=175).contains(&avg),
            "ambiguous bit block {bit_idx} luminance {avg} (expected clear dark or bright)"
        );
        if avg > 128 {
            payload |= 1u16 << bit_idx;
        }
    }

    let data = payload & 0x3FF;
    let parity = (payload >> 10) & 1;
    assert_eq!(
        (data.count_ones() as u16) & 1,
        parity,
        "parity mismatch decoding burned-in pixel frame code"
    );
    let shot_idx = (data & 0x3) as u8;
    let frame_num = ((data >> 2) & 0xFF) as u32;
    (shot_idx, frame_num)
}

fn build_two_shot_workspace(dir: &Path) {
    let mp4_a = dir.join("media/takes/take_a.mp4");
    let mp4_a2 = dir.join("media/takes/take_a2.mp4");
    let mp4_b = dir.join("media/takes/take_b.mp4");
    encode_burned_in_mp4(&mp4_a, 0, 24, 24);
    encode_burned_in_mp4(&mp4_a2, 0, 16, 24);
    encode_burned_in_mp4(&mp4_b, 1, 24, 24);

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09".to_string(),
            title: "V7 Burned-In Verification".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["gen09.a4.03a".to_string(), "gen09.a4.04".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "gen09.a4.03a".to_string(),
                title: "Shot A".to_string(),
                direction: "Burned-in shot A".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("take_a".to_string()),
                approved_take_id: Some("take_a".to_string()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
            Shot {
                id: "gen09.a4.04".to_string(),
                title: "Shot B".to_string(),
                direction: "Burned-in shot B".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("take_b".to_string()),
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![
            Take {
                id: "take_a".to_string(),
                shot_id: "gen09.a4.03a".to_string(),
                origin: TakeOrigin::Imported,
                quality_tier: Some(QualityTier::Standard),
                video: FileRef::from_file(&mp4_a, "media/takes/take_a.mp4").unwrap(),
                in_frame: 0,
                frame_count: 24,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                first_frame_sha256: Some("none".to_string()),
            },
            Take {
                id: "take_a2".to_string(),
                shot_id: "gen09.a4.03a".to_string(),
                origin: TakeOrigin::Imported,
                quality_tier: Some(QualityTier::Standard),
                video: FileRef::from_file(&mp4_a2, "media/takes/take_a2.mp4").unwrap(),
                in_frame: 0,
                frame_count: 16,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                first_frame_sha256: Some("none".to_string()),
            },
            Take {
                id: "take_b".to_string(),
                shot_id: "gen09.a4.04".to_string(),
                origin: TakeOrigin::Imported,
                quality_tier: Some(QualityTier::Standard),
                video: FileRef::from_file(&mp4_b, "media/takes/take_b.mp4").unwrap(),
                in_frame: 0,
                frame_count: 24,
                parent_take_id: None,
                repair_id: None,
                recipe: None,
                first_frame_sha256: Some("none".to_string()),
            },
        ],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let hist = ProjectHistoryV4::new();
    save_v4_workspace_pair(dir, &proj, &hist).expect("save workspace");
}

#[test]
fn v7_burned_in_exact_frame_1x_slowmo_cross_shot_range_copy_jump_and_persistence() {
    let _guard = serial_guard();
    let dir = temp_dir("burned_in");
    build_two_shot_workspace(&dir);

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));
    assert!(state.project_loaded);
    assert_eq!(state.chapter_timeline().total_frames(), 48);

    // 1. 1x single-step through all 48 frames (Shot A 0..23 -> Shot B 0..23) in full-chapter mode
    state.apply_action(Action::SetReviewLoopMode(0)); // Chapter
    state.seek_review_global(0, true);
    for expected_global in 0u32..48 {
        let expected_shot = (expected_global / 24) as usize;
        let expected_local = expected_global % 24;
        assert_eq!(state.selected_shot, expected_shot, "global={expected_global}");
        assert_eq!(state.playhead_frame, expected_local, "global={expected_global}");
        assert_eq!(state.current_global_frame(), expected_global);

        let rgb = state
            .ensure_review_frame_decoded()
            .expect("decoded proxy frame")
            .clone();
        let (dec_shot, dec_local) = decode_burned_in_code(&rgb);
        assert_eq!(
            (dec_shot as usize, dec_local),
            (expected_shot, expected_local),
            "1x single-step pixel mismatch at global {expected_global}"
        );
        if expected_global + 1 < 48 {
            state.apply_action(Action::StepFrame(1));
        }
    }

    // 2. 1x continuous playback across shot boundary via tick_playback
    state.seek_review_global(0, true);
    state.apply_action(Action::SetReviewLoopMode(0)); // Chapter
    state.apply_action(Action::SetReviewSpeed(0)); // 1x
    state.apply_action(Action::TogglePlay);
    assert!(state.playing);
    let dt_ms = 1000.0 / 24.0;
    for expected_global in 0u32..48 {
        let expected_shot = (expected_global / 24) as usize;
        let expected_local = expected_global % 24;
        assert_eq!(state.current_global_frame(), expected_global);
        assert_eq!(state.selected_shot, expected_shot);
        assert_eq!(state.playhead_frame, expected_local);
        let rgb = state
            .ensure_review_frame_decoded()
            .expect("decoded frame during 1x playback")
            .clone();
        assert_eq!(
            decode_burned_in_code(&rgb),
            (expected_shot as u8, expected_local),
            "1x tick pixel mismatch at global {expected_global}"
        );
        state.tick_playback(dt_ms);
    }
    // Reached chapter end -> stops cleanly at last frame; Space (TogglePlay) restarts from frame 0!
    assert!(!state.playing, "FullChapter playback must stop when reaching the end");
    assert_eq!(state.current_global_frame(), 47);
    state.apply_action(Action::TogglePlay);
    assert!(state.playing, "pressing Space at chapter end must restart playback from frame 0");
    assert_eq!(state.current_global_frame(), 0);
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);

    // 3. 1/4x slow-mo: strictly 1 frame per 4 ticks, ZERO skipped frames across shot boundary
    state.seek_review_global(18, true);
    state.apply_action(Action::SetReviewSpeed(2)); // Quarter (1/4x)
    state.apply_action(Action::TogglePlay);
    let mut visited_q = vec![state.current_global_frame()];
    for _ in 0..(10 * 4) {
        state.tick_playback(dt_ms);
        let g = state.current_global_frame();
        if *visited_q.last().unwrap() != g {
            visited_q.push(g);
        }
        let rgb = state.ensure_review_frame_decoded().expect("1/4x frame").clone();
        assert_eq!(
            decode_burned_in_code(&rgb),
            (state.selected_shot as u8, state.playhead_frame),
            "1/4x pixel mismatch at global {g}"
        );
    }
    let expected_q: Vec<u32> = (18..=28).collect();
    assert_eq!(visited_q, expected_q, "1/4x must visit every integer frame in strict order");
    state.apply_action(Action::TogglePlay);

    // 4. 1/8x slow-mo: strictly 1 frame per 8 ticks, ZERO skipped frames across shot boundary
    state.seek_review_global(21, true);
    state.apply_action(Action::SetReviewSpeed(3)); // Eighth (1/8x)
    state.apply_action(Action::TogglePlay);
    let mut visited_e = vec![state.current_global_frame()];
    for _ in 0..(6 * 8) {
        state.tick_playback(dt_ms);
        let g = state.current_global_frame();
        if *visited_e.last().unwrap() != g {
            visited_e.push(g);
        }
        let rgb = state.ensure_review_frame_decoded().expect("1/8x frame").clone();
        assert_eq!(
            decode_burned_in_code(&rgb),
            (state.selected_shot as u8, state.playhead_frame),
            "1/8x pixel mismatch at global {g}"
        );
    }
    let expected_e: Vec<u32> = (21..=27).collect();
    assert_eq!(visited_e, expected_e, "1/8x must visit every integer frame in strict order");
    state.apply_action(Action::TogglePlay);

    // 5. Cross-shot Range Loop [Shot A frame 20 ..= Shot B frame 4] -> 2 full revolutions
    state.apply_action(Action::SetReviewSpeed(0)); // 1x
    state.seek_review_global(20, true);
    state.apply_action(Action::SetReviewRangeIn);
    state.seek_review_global(28, true); // Shot B frame 4
    state.apply_action(Action::SetReviewRangeOut);
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 20,
            end_global: 28
        }
    );

    state.seek_review_global(20, true);
    state.apply_action(Action::TogglePlay);
    let mut seq = Vec::new();
    for _ in 0..19 {
        let cur = (state.selected_shot, state.playhead_frame);
        seq.push(cur);
        let rgb = state
            .ensure_review_frame_decoded()
            .expect("cross-shot loop frame")
            .clone();
        assert_eq!(
            decode_burned_in_code(&rgb),
            (cur.0 as u8, cur.1),
            "cross-shot loop pixel mismatch at {cur:?}"
        );
        state.tick_playback(dt_ms);
    }
    let one_rev = vec![
        (0, 20), (0, 21), (0, 22), (0, 23),
        (1, 0), (1, 1), (1, 2), (1, 3), (1, 4),
    ];
    let mut expected_two_revs = Vec::new();
    expected_two_revs.extend_from_slice(&one_rev);
    expected_two_revs.extend_from_slice(&one_rev);
    expected_two_revs.push((0, 20));
    assert_eq!(seq, expected_two_revs, "cross-shot range loop must match exact 2-rev sequence");
    state.apply_action(Action::TogglePlay);

    // 6. Copy Ref & Parse Jump roundtrip
    state.apply_action(Action::CopyReviewRef);
    let copied = state.review.last_copied_ref.clone();
    assert_eq!(
        copied,
        "gen09.a4.03a:20~gen09.a4.04:4 (global 20~28, takes take_a..take_b)"
    );
    state.apply_action(Action::ClearReviewRange);
    state.seek_review_global(0, true);
    assert_eq!(state.current_global_frame(), 0);

    state.review.review_jump_input.clear();
    state.apply_action(Action::FocusTextInput(TextInputTarget::ReviewJumpInput));
    state.apply_action(Action::CommitText(copied));
    state.apply_action(Action::ApplyReviewJump);
    state.apply_action(Action::BlurTextInput);
    assert_eq!((state.selected_shot, state.playhead_frame), (0, 20));
    assert_eq!(
        state.review.review_loop_mode,
        ReviewLoopMode::Range {
            start_global: 20,
            end_global: 28
        }
    );

    // Shorthand jumps: bare global "27", shorthand "A4-03a:15"
    state.review.review_jump_input = "27".to_string();
    state.apply_action(Action::ApplyReviewJump);
    assert_eq!((state.selected_shot, state.playhead_frame), (1, 3));

    state.review.review_jump_input = "A4-03a:15".to_string();
    state.apply_action(Action::ApplyReviewJump);
    assert_eq!((state.selected_shot, state.playhead_frame), (0, 15));

    // 7. Position persistence across tab switches & take switches
    state.seek_review_global(18, true);
    for tab in [
        WorkbenchTab::Chapter,
        WorkbenchTab::Characters,
        WorkbenchTab::Blocking,
        WorkbenchTab::Sound,
        WorkbenchTab::Export,
        WorkbenchTab::Video,
    ] {
        state.apply_action(Action::SelectTab(tab as usize));
    }
    assert_eq!(
        (state.selected_shot, state.playhead_frame),
        (0, 18),
        "returning to Video tab must preserve exact (selected_shot, playhead_frame)"
    );

    // Switch to shorter take (16f) -> clamped cleanly to frame 15
    state.apply_action(Action::SelectTake("take_a2".to_string()));
    assert_eq!(state.playhead_frame, 15);
    // Seek to frame 10 and switch back to take_a -> preserves frame 10!
    state.seek_review_global(10, true);
    state.apply_action(Action::SelectTake("take_a".to_string()));
    assert_eq!(state.playhead_frame, 10);
    let rgb = state.ensure_review_frame_decoded().expect("frame 10 after take switch").clone();
    assert_eq!(decode_burned_in_code(&rgb), (0, 10));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn v7_three_shot_fallback_continuity_mp4_first_frame_and_slate() {
    let _guard = serial_guard();
    let dir = temp_dir("fallback3");
    let mp4_s1 = dir.join("media/takes/s1_take.mp4");
    encode_burned_in_mp4(&mp4_s1, 0, 24, 24);

    let ff_src = dir.join("work/s2_ff_src.png");
    synthesize_keyframe_png(&ff_src, 320, 180, 42, SynthTierStyle::Standard)
        .expect("synthesize first-frame PNG");

    let mut proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: SCHEMA_PROJECT_V4.to_string(),
            id: "gen_09_fb".to_string(),
            title: "V7 Fallback Continuity".to_string(),
            fps: 24,
            width: 320,
            height: 180,
            shot_ids: vec!["s1".to_string(), "s2".to_string(), "s3".to_string()],
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: Vec::new(),
        shots: vec![
            Shot {
                id: "s1".to_string(),
                title: "Shot 1 Video".to_string(),
                direction: "Video take present".to_string(),
                duration_frames: 24,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: Some("take_s1".to_string()),
                approved_take_id: Some("take_s1".to_string()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None, act_label: None,
            },
            Shot {
                id: "s2".to_string(),
                title: "Shot 2 First Frame".to_string(),
                direction: "Only first-frame PNG available".to_string(),
                duration_frames: 12,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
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
                id: "s3".to_string(),
                title: "Shot 3 Empty Slate".to_string(),
                direction: "Dark slate fallback with direction text".to_string(),
                duration_frames: 12,
                lines: Vec::new(),
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Draft,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![Take {
            id: "take_s1".to_string(),
            shot_id: "s1".to_string(),
            origin: TakeOrigin::Imported,
            quality_tier: Some(QualityTier::Standard),
            video: FileRef::from_file(&mp4_s1, "media/takes/s1_take.mp4").unwrap(),
            in_frame: 0,
            frame_count: 24,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            first_frame_sha256: Some("none".to_string()),
        }],
        repairs: Vec::new(),
        sets: Vec::new(),
        objects: Vec::new(),
    };
    let mut hist = ProjectHistoryV4::new();
    let cand = attach_shot_first_frame(&dir, &mut proj, &mut hist, "s2", &ff_src, None)
        .expect("attach first frame");
    approve_shot_first_frame(&mut proj, &mut hist, "s2", &cand.id).expect("approve first frame");
    save_v4_workspace_pair(&dir, &proj, &hist).expect("save fallback workspace");

    let mut state = WorkbenchState::load_workspace(Some(&dir));
    state.use_null_audio_backend();
    state.apply_action(Action::SelectTab(WorkbenchTab::Video as usize));

    let tl = state.chapter_timeline();
    assert_eq!(tl.total_frames(), 48, "24 + 12 + 12 = 48 frames");

    state.apply_action(Action::SetReviewLoopMode(0)); // explicit full-chapter review mode
    state.seek_review_global(0, true);
    state.apply_action(Action::TogglePlay);
    let dt_ms = 1000.0 / 24.0;

    for g in 0u32..48 {
        assert_eq!(state.current_global_frame(), g);
        if g < 24 {
            assert_eq!(state.selected_shot, 0);
            let rgb = state.ensure_review_frame_decoded().expect("s1 video frame").clone();
            assert_eq!(decode_burned_in_code(&rgb), (0, g));
        } else if g < 36 {
            assert_eq!(state.selected_shot, 1);
            assert!(state.current_proxy_frame().is_none());
            assert!(
                state.current_review_fallback_first_frame().is_some(),
                "Shot 2 must show decoded first-frame PNG fallback at global {g}"
            );
        } else {
            assert_eq!(state.selected_shot, 2);
            assert!(state.current_proxy_frame().is_none());
            assert!(state.current_review_fallback_first_frame().is_none());
        }
        state.tick_playback(dt_ms);
    }
    assert!(!state.playing, "chapter playback must stop at the final frame");
    assert_eq!(state.current_global_frame(), 47, "must park on last frame at chapter end");
    state.apply_action(Action::TogglePlay);
    assert!(state.playing && state.current_global_frame() == 0, "Space at chapter end must restart from frame 0");
    state.apply_action(Action::TogglePlay);
    assert!(!state.playing);

    // Offscreen render check across all 3 visual modes (Video / First-Frame / Slate) <= 100 MiB
    for (g, name) in [(5u32, "mode_video.png"), (28u32, "mode_ff.png"), (40u32, "mode_slate.png")] {
        state.seek_review_global(g, true);
        let out_png = dir.join(name);
        let rep = render_frame_to_png(&mut state, 1366, 840, &out_png).expect("render PNG");
        assert!(out_png.is_file());
        assert!(
            rep.rss_mib <= 100.0,
            "RSS {:.1} MiB exceeded 100 MiB on {name}",
            rep.rss_mib
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
