//! R68 Per-Speaker Voice Track Color Coding, Speaker Badges, Legend, Overlap & Overflow UI Tests:
//! 1. Canonical Korean/English speaker palette (하나님=Gold, 내레이터=Slate, 노아=Blue,
//!    셈=Green, 함=Orange, 야벳=Purple), `voice_id` fallback, word-boundary safety,
//!    WCAG >= 4.5:1 dark-theme contrast, and deterministic fallback hashing.
//! 2. Multi-speaker shot (`셈` + `하나님` in one shot, matching `gen09.a2.03`) renders distinct
//!    per-speaker waveform/clip colors, speaker legend, hover tooltip in Watch tab, and
//!    per-speaker colors in Sound tab (`<= 100 MiB` RSS).
//! 3. Overlapping lines and shot-boundary audio overflow are detected, stacked into dual
//!    sub-lanes, and highlighted cleanly at both standard (`1280x800`) and narrow (`700x460`)
//!    viewports without panic or clipping.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use vcue_audio::wav::{write_wav_file, WavAudio, WavFormat};
use vcue_core::save_v4_workspace_pair;
use vcue_gui::speaker_palette::{
    classify_speaker_role, collect_chapter_speaker_legend, compute_overlap_intervals,
    contrast_ratio, resolve_speaker_style, resolve_voice_segments, SpeakerRole, DARK_WAVE_BG,
    OVERFLOW_ALERT_COLOR, OVERLAP_ALERT_COLOR,
};
use vcue_gui::{render_frame_to_png, render_to_buffer, WorkbenchState, WorkbenchTab};
use vcue_gui_primitives::controls::Controls;
use vcue_model::{
    Chapter, FileRef, Line, ProjectHistoryV4, ProjectV4, QualityTier, ScriptEntry, Shot,
    ShotLineRef, SCHEMA_PROJECT_V4,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SERIAL: Mutex<()> = Mutex::new(());

fn serial_guard() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vcue_r68_speaker_{tag}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp_dir");
    d
}

fn write_tone_wav(path: &Path, freq_hz: f32, dur_sec: f32, amp: f32, rel: &str) -> FileRef {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).expect("mkdir wav parent");
    }
    let sr = 48_000u32;
    let total = (sr as f32 * dur_sec).round() as usize;
    let mut samples = Vec::with_capacity(total);
    for i in 0..total {
        let t = (i as f32) / (sr as f32);
        samples.push((std::f32::consts::TAU * freq_hz * t).sin() * amp);
    }
    write_wav_file(
        path,
        &WavAudio {
            sample_rate: sr,
            channels: 1,
            samples,
        },
        WavFormat::Pcm16,
    )
    .expect("write wav");
    FileRef::from_file(path, rel).expect("hash wav")
}

fn rgb_channels(argb: u32) -> (u8, u8, u8) {
    (
        ((argb >> 16) & 0xFF) as u8,
        ((argb >> 8) & 0xFF) as u8,
        (argb & 0xFF) as u8,
    )
}

fn count_color_pixels(buf: &[u32], target_argb: u32) -> usize {
    let want = target_argb & 0x00FF_FFFF;
    buf.iter().filter(|&&px| (px & 0x00FF_FFFF) == want).count()
}

#[test]
fn canonical_speaker_palette_normalization_contrast_and_deterministic_fallback() {
    // 1. Canonical KO & EN variants resolve identically
    for (spk, vid, expected) in [
        ("하나님", "", SpeakerRole::God),
        ("God", "", SpeakerRole::God),
        ("여호와", "", SpeakerRole::God),
        ("야훼", "", SpeakerRole::God),
        ("하나님(목소리)", "", SpeakerRole::God),
        ("", "voice_god_deep", SpeakerRole::God),
        ("f48", "voice_god", SpeakerRole::God),
        ("내레이터", "", SpeakerRole::Narrator),
        ("해설", "", SpeakerRole::Narrator),
        ("Narrator", "", SpeakerRole::Narrator),
        ("", "", SpeakerRole::Narrator),
        ("노아", "", SpeakerRole::Noah),
        ("Noah", "", SpeakerRole::Noah),
        ("chr_era1_noah", "", SpeakerRole::Noah),
        ("셈", "", SpeakerRole::Shem),
        ("Shem", "", SpeakerRole::Shem),
        ("셈(장남)", "", SpeakerRole::Shem),
        ("f12", "voice_shem", SpeakerRole::Shem),
        ("함", "", SpeakerRole::Ham),
        ("Ham", "", SpeakerRole::Ham),
        ("chr_era1_ham", "", SpeakerRole::Ham),
        ("야벳", "", SpeakerRole::Japheth),
        ("Japheth", "", SpeakerRole::Japheth),
        ("chr_era1_japheth", "", SpeakerRole::Japheth),
    ] {
        assert_eq!(
            classify_speaker_role(spk, vid),
            expected,
            "speaker={spk:?}, voice_id={vid:?}"
        );
    }

    // Word-boundary safety: Abraham and 함께 must NOT false-positive as Ham,
    // and named custom speaker 아담 must NOT collapse into Narrator via placeholder voice_id.
    assert_eq!(classify_speaker_role("Abraham", ""), SpeakerRole::Other);
    assert_eq!(classify_speaker_role("함께", ""), SpeakerRole::Other);
    assert_eq!(
        classify_speaker_role("아담", "voice_narrator"),
        SpeakerRole::Other
    );

    // 2. Canonical palette RGB distinctness, hue expectations, and WCAG >= 4.5:1 dark contrast
    let god = resolve_speaker_style("하나님", "", "ko");
    let narrator = resolve_speaker_style("내레이터", "", "ko");
    let noah = resolve_speaker_style("노아", "", "ko");
    let shem = resolve_speaker_style("셈", "", "ko");
    let ham = resolve_speaker_style("함", "", "ko");
    let japheth = resolve_speaker_style("야벳", "", "ko");

    assert_eq!(god.display_name, "하나님");
    assert_eq!(narrator.display_name, "내레이터");
    assert_eq!(noah.display_name, "노아");
    assert_eq!(shem.display_name, "셈");
    assert_eq!(ham.display_name, "함");
    assert_eq!(japheth.display_name, "야벳");
    assert_eq!(resolve_speaker_style("하나님", "", "en").display_name, "God");
    assert_eq!(resolve_speaker_style("셈", "", "en").display_name, "Shem");

    let canonical = [&god, &narrator, &noah, &shem, &ham, &japheth];
    let unique_colors: BTreeSet<u32> = canonical.iter().map(|s| s.wave_bar).collect();
    assert_eq!(
        unique_colors.len(),
        6,
        "all 6 canonical speakers must have distinct wave_bar RGB colors"
    );

    // Hue checks: Gold, Slate, Blue, Green, Orange, Purple
    let (gr, gg, gb) = rgb_channels(god.wave_bar);
    assert!(gr > 220 && gg > 170 && gb < 80, "God must be gold: {:?}", (gr, gg, gb));
    let (nr, ng, nb) = rgb_channels(narrator.wave_bar);
    assert!(nb >= ng && ng >= nr && (nb - nr) < 60, "Narrator must be cool slate: {:?}", (nr, ng, nb));
    let (br, bg, bb) = rgb_channels(noah.wave_bar);
    assert!(bb > br && bb > bg, "Noah must be blue: {:?}", (br, bg, bb));
    let (sr, sg, sb) = rgb_channels(shem.wave_bar);
    assert!(sg > sr && sg > sb, "Shem must be green: {:?}", (sr, sg, sb));
    let (hr, hg, hb) = rgb_channels(ham.wave_bar);
    assert!(hr > 220 && hg > 100 && hg < 170 && hb < 90, "Ham must be orange: {:?}", (hr, hg, hb));
    let (jr, jg, jb) = rgb_channels(japheth.wave_bar);
    assert!(jb > jg && jr > jg, "Japheth must be purple: {:?}", (jr, jg, jb));

    for st in canonical {
        let wave_cr = contrast_ratio(st.wave_bar, DARK_WAVE_BG);
        let text_cr = contrast_ratio(st.text_tint, DARK_WAVE_BG);
        let badge_cr = contrast_ratio(st.badge_bg, st.badge_ink);
        assert!(
            wave_cr >= 4.5,
            "{} wave_bar contrast {:.2} < 4.5",
            st.display_name,
            wave_cr
        );
        assert!(
            text_cr >= 4.5,
            "{} text_tint contrast {:.2} < 4.5",
            st.display_name,
            text_cr
        );
        assert!(
            badge_cr >= 4.5,
            "{} badge contrast {:.2} < 4.5",
            st.display_name,
            badge_cr
        );
    }

    // 3. Deterministic fallback for unknown speakers
    let adam_a = resolve_speaker_style("아담", "", "ko");
    let adam_b = resolve_speaker_style("아담", "", "ko");
    assert_eq!(adam_a, adam_b);
    assert_eq!(adam_a.role, SpeakerRole::Other);
    assert!(contrast_ratio(adam_a.wave_bar, DARK_WAVE_BG) >= 4.5);
    assert!(contrast_ratio(adam_a.badge_bg, adam_a.badge_ink) >= 4.5);
    let eve_en = resolve_speaker_style("Eve", "", "en");
    let eve_lower = resolve_speaker_style("eve", "", "en");
    assert_eq!(eve_en.wave_bar, eve_lower.wave_bar);
}

#[test]
fn multi_speaker_shot_renders_distinct_colors_legend_tooltip_in_watch_and_sound() {
    let _guard = serial_guard();
    let dir = temp_dir("multi_speaker");

    let w_narr = write_tone_wav(&dir.join("audio/narr.wav"), 240.0, 1.5, 0.45, "audio/narr.wav");
    let w_noah = write_tone_wav(&dir.join("audio/noah.wav"), 180.0, 1.5, 0.45, "audio/noah.wav");
    let w_shem = write_tone_wav(&dir.join("audio/f12_shem.wav"), 300.0, 1.8, 0.50, "audio/f12_shem.wav");
    let w_god = write_tone_wav(&dir.join("audio/f48_god.wav"), 130.0, 2.0, 0.55, "audio/f48_god.wav");
    let w_ham = write_tone_wav(&dir.join("audio/ham.wav"), 260.0, 1.5, 0.45, "audio/ham.wav");
    let w_japh = write_tone_wav(&dir.join("audio/japh.wav"), 340.0, 1.5, 0.45, "audio/japh.wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r68_speakers".to_string(),
            title: "R68 Multi-Speaker Voice Palette".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec![
                "gen09.a2.02".to_string(),
                "gen09.a2.03".to_string(),
                "gen09.a2.04a".to_string(),
            ],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            bgm_regions: Vec::new(),
            script: vec![
                ScriptEntry {
                    id: "sc_1".to_string(),
                    verse: Some("1".to_string()),
                    speaker: "내레이터".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a2.02".to_string()),
                    text: "노아가 제단 앞에 섰다.".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 2막: 언약".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_2".to_string(),
                    verse: Some("2".to_string()),
                    speaker: "셈".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a2.03".to_string()),
                    text: "아버지, 하늘이 열립니다.".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 2막: 언약".to_string()),
                    adapted: false,
                },
                ScriptEntry {
                    id: "sc_3".to_string(),
                    verse: Some("3".to_string()),
                    speaker: "하나님".to_string(),
                    say: "voice".to_string(),
                    shot_id: Some("gen09.a2.03".to_string()),
                    text: "내가 너희와 언약을 세우리라.".to_string(),
                    part_label: Some("1부".to_string()),
                    act_label: Some("1부 2막: 언약".to_string()),
                    adapted: false,
                },
            ],
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "ln_narr".to_string(),
                speaker: "내레이터".to_string(),
                text: "노아가 제단 앞에 섰다.".to_string(),
                tts_text: None,
                voice_id: "voice_narrator".to_string(),
                audio: Some(w_narr),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_noah".to_string(),
                speaker: "노아".to_string(),
                text: "주여 우리를 기억하소서.".to_string(),
                tts_text: None,
                voice_id: "voice_noah".to_string(),
                audio: Some(w_noah),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_shem".to_string(),
                speaker: "셈".to_string(),
                text: "아버지, 하늘이 열립니다.".to_string(),
                tts_text: None,
                voice_id: "f12".to_string(),
                audio: Some(w_shem),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_god".to_string(),
                speaker: "하나님".to_string(),
                text: "내가 너희와 언약을 세우리라.".to_string(),
                tts_text: None,
                voice_id: "f48".to_string(),
                audio: Some(w_god),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_ham".to_string(),
                speaker: "함".to_string(),
                text: "저 빛을 보십시오.".to_string(),
                tts_text: None,
                voice_id: "voice_ham".to_string(),
                audio: Some(w_ham),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "ln_japh".to_string(),
                speaker: "야벳".to_string(),
                text: "무지개가 떠올랐습니다.".to_string(),
                tts_text: None,
                voice_id: "voice_japheth".to_string(),
                audio: Some(w_japh),
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "gen09.a2.02".to_string(),
                title: "Altar Prayer".to_string(),
                direction: "Noah kneels before the stone altar".to_string(),
                duration_frames: 96,
                lines: vec![
                    ShotLineRef { line_id: "ln_narr".to_string(), offset_frames: 0 },
                    ShotLineRef { line_id: "ln_noah".to_string(), offset_frames: 48 },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 2막: 언약".to_string()),
            },
            Shot {
                id: "gen09.a2.03".to_string(),
                title: "Shem and God".to_string(),
                direction: "Two-speaker shot: Shem reacts then God speaks".to_string(),
                duration_frames: 108,
                lines: vec![
                    ShotLineRef { line_id: "ln_shem".to_string(), offset_frames: 0 },
                    ShotLineRef { line_id: "ln_god".to_string(), offset_frames: 48 },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 2막: 언약".to_string()),
            },
            Shot {
                id: "gen09.a2.04a".to_string(),
                title: "Ham and Japheth".to_string(),
                direction: "Brothers look up at the rainbow".to_string(),
                duration_frames: 96,
                lines: vec![
                    ShotLineRef { line_id: "ln_ham".to_string(), offset_frames: 0 },
                    ShotLineRef { line_id: "ln_japh".to_string(), offset_frames: 48 },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: Some("1부".to_string()),
                act_label: Some("1부 2막: 언약".to_string()),
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    save_v4_workspace_pair(&dir, &proj, &ProjectHistoryV4::new()).expect("save workspace");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    assert_eq!(state.active_tab, WorkbenchTab::Main);

    // Legend is in canonical order: 하나님, 내레이터, 노아, 셈, 함, 야벳
    let legend = collect_chapter_speaker_legend(&state.project, "ko");
    let roles: Vec<SpeakerRole> = legend.iter().map(|s| s.role).collect();
    assert_eq!(
        roles,
        vec![
            SpeakerRole::God,
            SpeakerRole::Narrator,
            SpeakerRole::Noah,
            SpeakerRole::Shem,
            SpeakerRole::Ham,
            SpeakerRole::Japheth,
        ]
    );
    assert_eq!(state.v0.waveform.voice_segments.len(), 6);

    // Render Watch tab at 1280x800 and assert all 6 speaker colors appear in rendered pixels!
    let mut controls = Controls::default();
    let mut fs = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    let mut buf = vec![0u32; 1280 * 800];
    render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, 1280, 800);

    for spk in &legend {
        let px_cnt = count_color_pixels(&buf, spk.wave_bar);
        assert!(
            px_cnt >= 20,
            "expected Watch tab to render visible pixels for speaker {} ({:#010X}), got {px_cnt}",
            spk.display_name,
            spk.wave_bar
        );
    }

    // Hover over the Shem clip inside voice_lane_rect -> renders floating tooltip without panic
    let vr = state
        .v0
        .voice_lane_rect
        .get()
        .expect("voice_lane_rect recorded during Watch paint");
    let hover_x = vr[0] + (vr[2] - vr[0]) * 0.40;
    let hover_y = (vr[1] + vr[3]) * 0.5;
    state.v0.hover_pos = Some((hover_x, hover_y));
    let mut buf_hover = vec![0u32; 1280 * 800];
    render_to_buffer(
        &state,
        &mut controls,
        &mut fs,
        &mut swash,
        &mut buf_hover,
        1280,
        800,
    );
    assert_ne!(
        buf, buf_hover,
        "hovering over a voice clip must render the floating speaker tooltip"
    );
    state.v0.hover_pos = None;

    // Offscreen PNG render stays <= 100 MiB RSS
    let watch_png = dir.join("r68_watch.png");
    let rep = render_frame_to_png(&mut state, 1280, 800, &watch_png).expect("render watch png");
    assert!(rep.rss_mib <= 100.0, "RSS {:.2} MiB > 100 MiB", rep.rss_mib);

    // Switch to Sound tab -> renders speaker legend, speaker-colored WAV bars, and voice mini-strip
    state.active_tab = WorkbenchTab::Sound;
    state.ensure_audio_caches_loaded();
    let mut sound_buf = vec![0u32; 1280 * 800];
    render_to_buffer(
        &state,
        &mut controls,
        &mut fs,
        &mut swash,
        &mut sound_buf,
        1280,
        800,
    );
    for spk in [
        resolve_speaker_style("하나님", "", "ko"),
        resolve_speaker_style("셈", "", "ko"),
        resolve_speaker_style("노아", "", "ko"),
    ] {
        let px_cnt = count_color_pixels(&sound_buf, spk.wave_bar);
        assert!(
            px_cnt >= 16,
            "expected Sound tab to render speaker {} pixels ({:#010X}), got {px_cnt}",
            spk.display_name,
            spk.wave_bar
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn overlapping_and_overflowing_lines_highlight_cleanly_at_standard_and_narrow_700x460() {
    let _guard = serial_guard();
    let dir = temp_dir("overlap_narrow");

    // Shem (1.8s at 0f) overlaps God (2.5s at 24f), and God overflows Shot 1 (48f = 2.0s) into Shot 2!
    let w_shem = write_tone_wav(&dir.join("audio/shem.wav"), 310.0, 1.8, 0.50, "audio/shem.wav");
    let w_god = write_tone_wav(&dir.join("audio/god.wav"), 140.0, 2.5, 0.55, "audio/god.wav");
    let w_noah = write_tone_wav(&dir.join("audio/noah.wav"), 190.0, 1.5, 0.45, "audio/noah.wav");

    let proj = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: "ch_r68_overlap".to_string(),
            title: "R68 Overlap & Narrow Viewport".to_string(),
            fps: 24,
            width: 1280,
            height: 720,
            shot_ids: vec!["a2.03".to_string(), "a2.04a".to_string()],
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            bgm_regions: Vec::new(),
            script: Vec::new(),
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        sheets: Vec::new(),
        lines: vec![
            Line {
                id: "l_shem".to_string(),
                speaker: "셈".to_string(),
                text: "셈의 짧은 대사".to_string(),
                tts_text: None,
                voice_id: "f12".to_string(),
                audio: Some(w_shem),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_god".to_string(),
                speaker: "하나님".to_string(),
                text: "하나님 음성이 샷 경계를 넘어 이어집니다".to_string(),
                tts_text: None,
                voice_id: "f48".to_string(),
                audio: Some(w_god),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_noah".to_string(),
                speaker: "노아".to_string(),
                text: "다음 샷의 노아 대사".to_string(),
                tts_text: None,
                voice_id: "voice_noah".to_string(),
                audio: Some(w_noah),
                audio_text_sha256: None,
                subtitle_only: false,
            },
            // Extra unassigned/extra speakers to stress-test legend overflow pill at 700x460
            Line {
                id: "l_narr".to_string(),
                speaker: "내레이터".to_string(),
                text: "해설".to_string(),
                tts_text: None,
                voice_id: "voice_narrator".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_ham".to_string(),
                speaker: "함".to_string(),
                text: "함".to_string(),
                tts_text: None,
                voice_id: "voice_ham".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_japh".to_string(),
                speaker: "야벳".to_string(),
                text: "야벳".to_string(),
                tts_text: None,
                voice_id: "voice_japheth".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_adam".to_string(),
                speaker: "아담".to_string(),
                text: "아담".to_string(),
                tts_text: None,
                voice_id: "voice_adam".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
            Line {
                id: "l_eve".to_string(),
                speaker: "이브".to_string(),
                text: "이브".to_string(),
                tts_text: None,
                voice_id: "voice_eve".to_string(),
                audio: None,
                audio_text_sha256: None,
                subtitle_only: false,
            },
        ],
        shots: vec![
            Shot {
                id: "a2.03".to_string(),
                title: "Overlap Shot".to_string(),
                direction: "Shem and God overlap, God overflows shot boundary".to_string(),
                duration_frames: 48,
                lines: vec![
                    ShotLineRef { line_id: "l_shem".to_string(), offset_frames: 0 },
                    ShotLineRef { line_id: "l_god".to_string(), offset_frames: 24 },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Highlight,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: None,
            },
            Shot {
                id: "a2.04a".to_string(),
                title: "Next Shot".to_string(),
                direction: "Noah responds".to_string(),
                duration_frames: 60,
                lines: vec![
                    ShotLineRef { line_id: "l_noah".to_string(), offset_frames: 0 },
                    ShotLineRef { line_id: "l_narr".to_string(), offset_frames: 24 },
                    ShotLineRef { line_id: "l_ham".to_string(), offset_frames: 32 },
                    ShotLineRef { line_id: "l_japh".to_string(), offset_frames: 40 },
                    ShotLineRef { line_id: "l_adam".to_string(), offset_frames: 48 },
                    ShotLineRef { line_id: "l_eve".to_string(), offset_frames: 54 },
                ],
                sheet_ids: Vec::new(),
                selected_take_id: None,
                approved_take_id: None,
                quality_tier: QualityTier::Standard,
                blocking: None,
                first_frames: Vec::new(),
                selected_first_frame_id: None,
                approved_first_frame_id: None,
                no_first_frame: true,
                part_label: None,
                act_label: None,
            },
        ],
        takes: Vec::new(),
        repairs: Vec::new(),
        sets: Vec::new(),
    };
    save_v4_workspace_pair(&dir, &proj, &ProjectHistoryV4::new()).expect("save overlap workspace");

    let mut state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("ko"));
    state.use_null_audio_backend();
    let tl = state.chapter_timeline();
    let resolved = resolve_voice_segments(
        &state.project,
        &tl,
        &state.v0.waveform.voice_segments,
        &state.line_audio_cache,
        "ko",
    );

    let shem_seg = resolved.iter().find(|s| s.line_id == "l_shem").expect("shem seg");
    let god_seg = resolved.iter().find(|s| s.line_id == "l_god").expect("god seg");
    assert!(shem_seg.overlaps_other, "Shem must be flagged as overlapping");
    assert!(god_seg.overlaps_other, "God must be flagged as overlapping");
    assert!(god_seg.overflows_shot, "God WAV exceeds 48f shot boundary and must flag overflows_shot");
    assert_ne!(
        shem_seg.sub_lane, god_seg.sub_lane,
        "overlapping segments must stack into distinct sub-lanes (0 vs 1)"
    );
    let overlap_iv = compute_overlap_intervals(&resolved);
    assert!(!overlap_iv.is_empty(), "expected non-empty overlap intervals");

    // Render at both standard (1280x800) and narrow (700x460) with hover active on the overlap!
    let mut controls = Controls::default();
    let mut fs = cosmic_text::FontSystem::new();
    let mut swash = cosmic_text::SwashCache::new();
    for (w, h) in [(1280usize, 800usize), (700usize, 460usize)] {
        let mut buf = vec![0u32; w * h];
        render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, w, h);

        let vr = state
            .v0
            .voice_lane_rect
            .get()
            .expect("voice_lane_rect must be populated");
        assert!(vr[0] >= 0.0 && vr[2] <= w as f32 && vr[1] >= 0.0 && vr[3] <= h as f32);
        assert!(
            count_color_pixels(&buf, OVERLAP_ALERT_COLOR) > 10,
            "expected overlap alert pixels at {w}x{h}"
        );
        assert!(
            count_color_pixels(&buf, OVERFLOW_ALERT_COLOR) > 10,
            "expected shot-overflow alert pixels at {w}x{h}"
        );

        // Hover over overlapping region at this viewport size (must not panic or clip)
        state.v0.hover_pos = Some((vr[0] + (vr[2] - vr[0]) * 0.30, (vr[1] + vr[3]) * 0.5));
        render_to_buffer(&state, &mut controls, &mut fs, &mut swash, &mut buf, w, h);
        state.v0.hover_pos = None;
    }

    // Verify EN narrow PNG export works cleanly too
    let mut en_state = WorkbenchState::load_workspace_with_lang(Some(&dir), Some("en"));
    en_state.use_null_audio_backend();
    let narrow_png = dir.join("r68_narrow_en.png");
    let rep = render_frame_to_png(&mut en_state, 700, 460, &narrow_png).expect("render 700x460");
    assert_eq!((rep.width, rep.height), (700, 460));
    assert!(rep.rss_mib <= 100.0);

    let _ = fs::remove_dir_all(&dir);
}
