//! CPU-only Genesis Ch09 v0.0.4 sample project generator (zero GPU).
//!
//! Produces real BT.709 672x384 MP4 clips (via external `ffmpeg`), real PCM16 WAV voice/BGM
//! assets (via pure-Rust `vcue-audio`), real 4-view RGB8 PNG character sheets and keyframe
//! (via pure-Rust `vcue-splice`), plus three pre-generated candidate bridge clips for
//! GPU-free repair, seam-comparison, undo, and chapter export verification.

use crate::v4_workflow::save_v4_workspace_pair;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use vcue_audio::{write_wav_pcm16, WavAudio};
use vcue_job::{ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{
    sha256_bytes, sha256_file, BgmRegion, Chapter, FileRef, FourViews, Line, ProjectHistoryV4,
    ProjectV4, QualityTier, Recipe, Sheet, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin,
    HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};
use vcue_splice::{find_ffmpeg_bin, write_rgb_png, RgbFrame};

pub const SAMPLE_FPS: u32 = 24;
pub const SAMPLE_WIDTH: u32 = 672;
pub const SAMPLE_HEIGHT: u32 = 384;
pub const SAMPLE_SHOT1_ID: &str = "gen09.a2.07b";
pub const SAMPLE_SHOT2_ID: &str = "gen09.a4.03a";
pub const SAMPLE_SHOT1_FRAMES: u32 = 96;
pub const SAMPLE_SHOT2_FRAMES: u32 = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleProjectReport {
    pub root_dir: PathBuf,
    pub project_path: PathBuf,
    pub history_path: PathBuf,
    pub models_path: PathBuf,
    pub shot_count: usize,
    pub take_count: usize,
    pub candidate_files: Vec<PathBuf>,
}

fn run_ffmpeg(ffmpeg_bin: &Path, args: &[String]) -> Result<(), String> {
    let output = Command::new(ffmpeg_bin)
        .args(args)
        .output()
        .map_err(|e| format!("failed to spawn {}: {e}", ffmpeg_bin.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "ffmpeg failed (code {:?}): {stderr}",
            output.status.code()
        ));
    }
    Ok(())
}

fn generate_bt709_mp4(
    ffmpeg_bin: &Path,
    out_mp4: &Path,
    duration_sec: u32,
    extra_vf: &str,
) -> Result<(), String> {
    if let Some(parent) = out_mp4.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let vf = if extra_vf.is_empty() {
        "format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709".to_string()
    } else {
        format!(
            "{extra_vf},format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        )
    };
    let args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "2".to_string(),
        "-f".to_string(),
        "lavfi".to_string(),
        "-i".to_string(),
        format!(
            "testsrc2=size={}x{}:rate={}:duration={}",
            SAMPLE_WIDTH, SAMPLE_HEIGHT, SAMPLE_FPS, duration_sec
        ),
        "-vf".to_string(),
        vf,
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "2".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-crf".to_string(),
        "16".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-r".to_string(),
        SAMPLE_FPS.to_string(),
        "-fps_mode".to_string(),
        "cfr".to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        out_mp4.to_string_lossy().into_owned(),
    ];
    run_ffmpeg(ffmpeg_bin, &args)
}

fn generate_bridge_from_base(
    ffmpeg_bin: &Path,
    base_mp4: &Path,
    out_mp4: &Path,
    start_frame: u32,
    end_frame: u32,
    extra_vf: &str,
) -> Result<(), String> {
    if let Some(parent) = out_mp4.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let count = end_frame.saturating_sub(start_frame);
    let vf = if extra_vf.is_empty() {
        format!(
            "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        )
    } else {
        format!(
            "trim=start_frame={start_frame}:end_frame={end_frame},setpts=PTS-STARTPTS,{extra_vf},format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709"
        )
    };
    let args = vec![
        "-y".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-threads".to_string(),
        "2".to_string(),
        "-i".to_string(),
        base_mp4.to_string_lossy().into_owned(),
        "-vf".to_string(),
        vf,
        "-frames:v".to_string(),
        count.to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-threads".to_string(),
        "2".to_string(),
        "-preset".to_string(),
        "veryfast".to_string(),
        "-crf".to_string(),
        "16".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-r".to_string(),
        SAMPLE_FPS.to_string(),
        "-fps_mode".to_string(),
        "cfr".to_string(),
        "-color_primaries".to_string(),
        "bt709".to_string(),
        "-color_trc".to_string(),
        "bt709".to_string(),
        "-colorspace".to_string(),
        "bt709".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        out_mp4.to_string_lossy().into_owned(),
    ];
    run_ffmpeg(ffmpeg_bin, &args)
}

/// Write a gated PCM16 voice WAV with strict `0.0` silence floor outside speech intervals
/// and raised-cosine fade ramps into resonant low baritone harmonics.
fn write_gated_god_voice_wav(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let sr = 24_000u32;
    let total_samples = (sr as usize) * 3; // 3.0s
    let fade_sec = 0.12_f32;
    let spans: &[(f32, f32)] = &[(0.25, 1.35), (1.60, 2.70)];

    let mut samples = vec![0.0_f32; total_samples];
    for (i, sample) in samples.iter_mut().enumerate() {
        let t = (i as f32) / (sr as f32);
        let mut env = 0.0_f32;
        for &(s, e) in spans {
            if t >= s && t <= e {
                let mut g = 1.0_f32;
                if t - s < fade_sec {
                    g *= 0.5 * (1.0 - (PI * (t - s) / fade_sec).cos());
                }
                if e - t < fade_sec {
                    g *= 0.5 * (1.0 - (PI * (e - t) / fade_sec).cos());
                }
                env = env.max(g);
            }
        }
        if env > 0.0 {
            let f0 = 108.0 + 4.0 * (2.0 * PI * 1.4 * t).sin();
            let raw = 0.24 * (2.0 * PI * f0 * t).sin()
                + 0.12 * (2.0 * PI * (f0 * 2.0) * t).sin()
                + 0.06 * (2.0 * PI * (f0 * 3.0) * t).sin();
            *sample = raw * env;
        }
    }

    let wav = WavAudio {
        sample_rate: sr,
        channels: 1,
        samples,
    };
    write_wav_pcm16(path, &wav).map_err(|e| format!("write voice wav {}: {e}", path.display()))
}

/// Write a warm ambient stereo BGM WAV (`bgm_covenant.wav`, 4.5s) for Shot 1 only.
fn write_covenant_bgm_wav(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let sr = 24_000u32;
    let total_frames = ((sr as f32) * 4.5) as usize;
    let mut samples = Vec::with_capacity(total_frames * 2);
    for i in 0..total_frames {
        let t = (i as f32) / (sr as f32);
        let swell = 0.85 + 0.15 * (2.0 * PI * 0.25 * t).sin();
        let left = swell
            * (0.14 * (2.0 * PI * 146.83 * t).sin()
                + 0.09 * (2.0 * PI * 220.0 * t).sin()
                + 0.06 * (2.0 * PI * 293.66 * t).sin());
        let right = swell
            * (0.14 * (2.0 * PI * 146.83 * t).sin()
                + 0.09 * (2.0 * PI * 220.0 * t + 0.35).sin()
                + 0.06 * (2.0 * PI * 329.63 * t).sin());
        samples.push(left);
        samples.push(right);
    }

    let wav = WavAudio {
        sample_rate: sr,
        channels: 2,
        samples,
    };
    write_wav_pcm16(path, &wav).map_err(|e| format!("write bgm wav {}: {e}", path.display()))
}

/// Write a deterministic procedural RGB8 PNG sheet view or keyframe with clean visual structure.
fn write_procedural_png(
    path: &Path,
    width: u32,
    height: u32,
    bg_rgb: [u8; 3],
    garment_rgb: [u8; 3],
    angle_tag: u8,
) -> Result<(), String> {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w * h * 3];
    let cx = (w as i32) / 2;
    let head_cy = (h as i32) / 4;
    let head_r = (w.min(h) as i32) / 7;

    for y in 0..h {
        let grad = ((y as f32) / (h.max(1) as f32) * 18.0) as i32;
        for x in 0..w {
            let idx = (y * w + x) * 3;
            let mut r = (bg_rgb[0] as i32 + grad - 9).clamp(0, 255) as u8;
            let mut g = (bg_rgb[1] as i32 + grad - 9).clamp(0, 255) as u8;
            let mut b = (bg_rgb[2] as i32 + grad - 9).clamp(0, 255) as u8;

            let dx = x as i32 - cx;
            let dy_head = y as i32 - head_cy;
            let in_head = dx * dx + dy_head * dy_head <= head_r * head_r;
            let torso_top = head_cy + head_r + 4;
            let torso_bot = (h as i32 * 7) / 8;
            let half_w = ((w as i32) / 4) + ((y as i32 - torso_top).max(0) / 14);
            let in_torso = (y as i32) >= torso_top && (y as i32) <= torso_bot && dx.abs() <= half_w;

            if in_torso {
                let stripe = if ((x + y + angle_tag as usize * 7) % 16) < 2 {
                    10i32
                } else {
                    0
                };
                r = (garment_rgb[0] as i32 - stripe).clamp(0, 255) as u8;
                g = (garment_rgb[1] as i32 - stripe).clamp(0, 255) as u8;
                b = (garment_rgb[2] as i32 - stripe).clamp(0, 255) as u8;
            } else if in_head {
                let offset_x = match angle_tag {
                    1 => -head_r / 3, // left
                    2 => head_r / 3,  // right
                    _ => 0,
                };
                let is_back = angle_tag == 3;
                if is_back || (dx - offset_x).abs() > (head_r * 2) / 3 {
                    r = 62;
                    g = 48;
                    b = 38;
                } else {
                    r = 198;
                    g = 158;
                    b = 128;
                }
            }

            pixels[idx] = r;
            pixels[idx + 1] = g;
            pixels[idx + 2] = b;
        }
    }

    let frame = RgbFrame::new(width, height, pixels)
        .map_err(|e| format!("construct png frame {}: {e}", path.display()))?;
    write_rgb_png(path, &frame).map_err(|e| format!("write png {}: {e}", path.display()))
}

fn file_ref_checked(root: &Path, rel_path: &str) -> Result<FileRef, String> {
    let abs = root.join(rel_path);
    let sha256 = sha256_file(&abs)
        .map_err(|e| format!("sha256 {}: {e}", abs.display()))?;
    Ok(FileRef {
        path: rel_path.to_string(),
        sha256,
    })
}

fn build_four_views(
    root: &Path,
    prefix: &str,
    bg_rgb: [u8; 3],
    garment_rgb: [u8; 3],
) -> Result<FourViews, String> {
    let specs = [
        ("front", 0u8),
        ("left", 1u8),
        ("right", 2u8),
        ("back", 3u8),
    ];
    let mut refs: Vec<FileRef> = Vec::with_capacity(4);
    for (name, tag) in specs {
        let rel = format!("sheets/{prefix}_{name}.png");
        write_procedural_png(&root.join(&rel), 192, 256, bg_rgb, garment_rgb, tag)?;
        refs.push(file_ref_checked(root, &rel)?);
    }
    Ok(FourViews {
        face: None,
        front: Some(refs[0].clone()),
        left: Some(refs[1].clone()),
        right: Some(refs[2].clone()),
        back: Some(refs[3].clone()),
    })
}

/// Generate a complete, CPU-only Genesis Ch09 `vcue.project/v4` + `vcue.history/v4`
/// sample workspace with real BT.709 MP4s, gated PCM16 WAVs, 4-view PNG sheets,
/// and three external candidate bridge clips for GPU-free testing and UX auditing.
pub fn create_gen09_sample_project(out_dir: &Path) -> Result<SampleProjectReport, String> {
    if out_dir.join(PROJECT_V4_FILENAME).exists() {
        return Err(format!(
            "refusing to overwrite existing {}: target directory '{}' already contains a VCUE v4 project",
            PROJECT_V4_FILENAME,
            out_dir.display()
        ));
    }
    let ffmpeg = find_ffmpeg_bin().map_err(|e| format!("locate ffmpeg: {e}"))?;
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("create sample project dir {}: {e}", out_dir.display()))?;

    // 1. Real BT.709 672x384 24fps shot base MP4s
    let shot1_rel = "media/shot1_base.mp4";
    let shot2_rel = "media/shot2_base.mp4";
    generate_bt709_mp4(
        &ffmpeg,
        &out_dir.join(shot1_rel),
        SAMPLE_SHOT1_FRAMES / SAMPLE_FPS,
        "lutrgb=r='val*0.88+14':g='val*0.88+16':b='val*0.92+12'",
    )?;
    // Keep Shot 2 levels cleanly inside [18..237] so warm gain/bias shift never clips.
    generate_bt709_mp4(
        &ffmpeg,
        &out_dir.join(shot2_rel),
        SAMPLE_SHOT2_FRAMES / SAMPLE_FPS,
        "hue=h=28:s=0.82,lutrgb=r='val*0.86+18':g='val*0.86+18':b='val*0.86+18'",
    )?;

    // 2. Real WAV voice (gated silence floor) and Shot-1-only BGM (leaving Shot 2 silent!)
    let voice_rel = "audio/line_god_01.wav";
    let bgm_rel = "audio/bgm_covenant.wav";
    write_gated_god_voice_wav(&out_dir.join(voice_rel))?;
    write_covenant_bgm_wav(&out_dir.join(bgm_rel))?;

    // 3. Real 4-view PNG character sheets (locked Era 1 Shem and Japheth)
    let shem_views = build_four_views(out_dir, "shem", [44, 48, 56], [224, 214, 192])?;
    let japheth_views = build_four_views(out_dir, "japheth", [48, 44, 42], [134, 98, 68])?;

    let sheet_shem = Sheet {
        id: "sheet_shem_era1".to_string(),
        character_id: "chr_era1_shem".to_string(),
        age: "30s".to_string(),
        display_name: Some("셈".to_string()),
        age_label: Some("30대".to_string()),
        outfit: "크림 생삼베 겉옷".to_string(),
        views: shem_views,
        forbid: vec!["현대 의복 금지".to_string(), "금속 단추 금지".to_string()],
        locked: true,
    };
    let sheet_japheth = Sheet {
        id: "sheet_japheth_era1".to_string(),
        character_id: "chr_era1_japheth".to_string(),
        age: "30s".to_string(),
        display_name: Some("야벳".to_string()),
        age_label: Some("30대".to_string()),
        outfit: "갈색 생삼베 겉옷".to_string(),
        views: japheth_views,
        forbid: vec!["현대 의복 금지".to_string(), "가죽 부츠 금지".to_string()],
        locked: true,
    };

    // 4. Pre-generated external candidate bridge clips (for Shot 2 starting at frame 24) + keyframe
    let cand_good_a = out_dir.join("media/candidates/cand_bridge_good_a.mp4");
    let cand_good_b = out_dir.join("media/candidates/cand_bridge_good_b.mp4");
    let cand_bad_opp = out_dir.join("media/candidates/cand_bridge_bad_opposite.mp4");
    let keyframe_regen = out_dir.join("media/candidates/keyframe_regen_to_cut.png");

    let shot2_abs = out_dir.join(shot2_rel);
    generate_bridge_from_base(&ffmpeg, &shot2_abs, &cand_good_a, 24, SAMPLE_SHOT2_FRAMES, "")?;
    generate_bridge_from_base(
        &ffmpeg,
        &shot2_abs,
        &cand_good_b,
        24,
        SAMPLE_SHOT2_FRAMES,
        "lutrgb=r='clip(val*1.04+3,0,255)':g='clip(val*1.00+1,0,255)':b='clip(val*0.95+2,0,255)'",
    )?;
    generate_bridge_from_base(
        &ffmpeg,
        &shot2_abs,
        &cand_bad_opp,
        24,
        SAMPLE_SHOT2_FRAMES,
        "hflip,negate",
    )?;
    write_procedural_png(
        &keyframe_regen,
        SAMPLE_WIDTH,
        SAMPLE_HEIGHT,
        [38, 42, 48],
        [208, 196, 174],
        3,
    )?;

    // 5. Build FileRefs with genuine SHA-256 digests
    let shot1_video_ref = file_ref_checked(out_dir, shot1_rel)?;
    let shot2_video_ref = file_ref_checked(out_dir, shot2_rel)?;
    let voice_ref = file_ref_checked(out_dir, voice_rel)?;
    let bgm_ref = file_ref_checked(out_dir, bgm_rel)?;

    // Shot 1 base take has realistic Recipe with real FileRef SHA-256 inputs so modifying
    // line_god_01.audio or either locked Sheet immediately triggers StaleStatus::NeedsRefresh.
    let mut shot1_recipe_inputs = vec![voice_ref.clone()];
    for (_, view_ref) in sheet_shem.views.iter_named() {
        shot1_recipe_inputs.push(view_ref.clone());
    }
    for (_, view_ref) in sheet_japheth.views.iter_named() {
        shot1_recipe_inputs.push(view_ref.clone());
    }

    let take_shot1 = Take {
        id: "take_shot1_base".to_string(),
        shot_id: SAMPLE_SHOT1_ID.to_string(),
        origin: TakeOrigin::Generated,
        video: shot1_video_ref,
        in_frame: 0,
        frame_count: SAMPLE_SHOT1_FRAMES,
        parent_take_id: None,
        repair_id: None,
        recipe: Some(Recipe {
            engine: "H3".to_string(),
            workflow_sha: "gen09_sample_h3_v4_0001".to_string(),
            prompt: "창세기 9장 무지개 언약 구름 사이 무지개 아래 셈과 야벳이 경외로 바라보는 장면"
                .to_string(),
            seed: 90207,
            inputs: shot1_recipe_inputs,
            role_inputs: Vec::new(),
        }),
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    };

    // Shot 2 base take is Imported with recipe: None -> verifies StaleStatus::Indeterminate ("판단 불가")
    let take_shot2 = Take {
        id: "take_shot2_base".to_string(),
        shot_id: SAMPLE_SHOT2_ID.to_string(),
        origin: TakeOrigin::Imported,
        video: shot2_video_ref,
        in_frame: 0,
        frame_count: SAMPLE_SHOT2_FRAMES,
        parent_take_id: None,
        repair_id: None,
        recipe: None,
        quality_tier: Some(QualityTier::Standard),
        first_frame_sha256: None,
    };

    let project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_gen09_sample".to_string(),
            title: "창세기 9장 (뒷걸음의 경건 샘플)".to_string(),
            fps: SAMPLE_FPS,
            width: SAMPLE_WIDTH,
            height: SAMPLE_HEIGHT,
            shot_ids: vec![SAMPLE_SHOT1_ID.to_string(), SAMPLE_SHOT2_ID.to_string()],
            bgm_regions: vec![BgmRegion {
                id: "bgm_covenant".to_string(),
                audio: bgm_ref,
                start: ShotAnchor {
                    shot_id: SAMPLE_SHOT1_ID.to_string(),
                    offset_frames: 0,
                },
                end: ShotAnchor {
                    shot_id: SAMPLE_SHOT1_ID.to_string(),
                    offset_frames: SAMPLE_SHOT1_FRAMES,
                },
                source_in_ms: 0,
                source_out_ms: None,
                candidate_id: None,
                gain_db: -6.0,
                duck_db: -10.5,
                fade_in_ms: 250,
                fade_out_ms: 400,
            }],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines: vec![Line {
            id: "line_god_01".to_string(),
            speaker: "하나님".to_string(),
            text: "내가 내 무지개를 구름 속에 두었나니".to_string(),
            tts_text: None,
            voice_id: "voice_god_deep".to_string(),
            audio: Some(voice_ref),
            audio_text_sha256: Some(sha256_bytes(
                "내가 내 무지개를 구름 속에 두었나니".as_bytes(),
            )),
            subtitle_only: false,
        }],
        shots: vec![
            Shot {
                id: SAMPLE_SHOT1_ID.to_string(),
                title: "무지개 언약".to_string(),
                direction: "구름 속에 두신 무지개 아래 언약을 선포하는 장면".to_string(),
                duration_frames: SAMPLE_SHOT1_FRAMES,
                lines: vec![ShotLineRef {
                    line_id: "line_god_01".to_string(),
                    offset_frames: 12,
                }],
                sheet_ids: vec![sheet_shem.id.clone(), sheet_japheth.id.clone()],
                selected_take_id: Some(take_shot1.id.clone()),
                approved_take_id: Some(take_shot1.id.clone()),
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
            Shot {
                id: SAMPLE_SHOT2_ID.to_string(),
                title: "뒷걸음의 경건 (4막 조용한 정점)".to_string(),
                direction: "must_review: 셈과 야벳이 겉옷을 메고 앞만 보며 뒷걸음침".to_string(),
                duration_frames: SAMPLE_SHOT2_FRAMES,
                lines: Vec::new(),
                sheet_ids: vec![sheet_shem.id.clone(), sheet_japheth.id.clone()],
                selected_take_id: Some(take_shot2.id.clone()),
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: false,
                part_label: None, act_label: None,
            },
        ],
        takes: vec![take_shot1, take_shot2],
        repairs: Vec::new(),
        sheets: vec![sheet_shem, sheet_japheth],
        sets: Vec::new(),
        objects: Vec::new(),
    };

    project
        .validate()
        .map_err(|e| format!("sample project validation failed: {e}"))?;

    let mut history = ProjectHistoryV4::new();
    history.selected_shot_id = Some(SAMPLE_SHOT2_ID.to_string());
    history.playhead_frame = 0;

    let project_path = out_dir.join(PROJECT_V4_FILENAME);
    let history_path = out_dir.join(HISTORY_V4_FILENAME);
    let models_path = out_dir.join(MODELS_V1_FILENAME);
    let catalog = ModelCatalog::default_pre_gpu();
    save_v4_workspace_pair(out_dir, &project, &history)?;
    catalog
        .save_atomic(&models_path)
        .map_err(|e| format!("save {}: {e}", models_path.display()))?;

    Ok(SampleProjectReport {
        root_dir: out_dir.to_path_buf(),
        project_path,
        history_path,
        models_path,
        shot_count: project.shots.len(),
        take_count: project.takes.len(),
        candidate_files: vec![cand_good_a, cand_good_b, cand_bad_opp, keyframe_regen],
    })
}
