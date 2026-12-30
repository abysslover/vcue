//! Per-speaker dark-theme color coding, normalization (`speaker` + `voice_id` fallback),
//! contrast-safe badge/text palette, deterministic fallback hashing, and voice-track
//! segment layout / overlap detection for VCUE Watch & Sound timelines.

use crate::state::LineAudioPreview;
use std::collections::{BTreeMap, BTreeSet};
use vcue_core::{ChapterTimeline, WaveVoiceSegment};
use vcue_model::ProjectV4;

/// Dark waveform canvas background (`#1B1E25`) used for contrast & muted color blending.
pub const DARK_WAVE_BG: u32 = 0xFF1B_1E25;
/// Dark ink for light/high-luminance speaker pills.
pub const DARK_BADGE_INK: u32 = 0xFF0A_0D12;
/// Light ink for dark/low-luminance speaker pills.
pub const LIGHT_BADGE_INK: u32 = 0xFFF8_FAFC;

/// Vivid coral-red alert color for overlapping voice segments.
pub const OVERLAP_ALERT_COLOR: u32 = 0xFFFF_4D6D;
/// Translucent-feel dark crimson fill behind overlapping voice intervals.
pub const OVERLAP_BAND_BG: u32 = 0xFF4B_1622;
/// Bright amber-orange alert color when a voice WAV overflows its shot boundary.
pub const OVERFLOW_ALERT_COLOR: u32 = 0xFFFF_B703;
/// Dark warning fill for the portion of a voice clip extending past its shot boundary.
pub const OVERFLOW_TAIL_FILL: u32 = 0xFF4D_1D1D;

/// Canonical speaker role ordering for fixed dark-theme palette and chapter legend sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpeakerRole {
    God = 0,
    Narrator = 1,
    Noah = 2,
    Shem = 3,
    Ham = 4,
    Japheth = 5,
    Other = 6,
}

/// Complete dark-theme color & label specification for a speaker on timelines and badges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerStyle {
    pub role: SpeakerRole,
    pub canonical_key: String,
    pub display_name: String,
    /// Primary high-contrast ARGB color for waveform bars, legend swatches, and top accent stripes.
    pub wave_bar: u32,
    /// Dimmed ARGB color used when the Voice track is muted.
    pub wave_bar_muted: u32,
    /// Dark-tinted ARGB fill for voice clip bars and legend chips.
    pub clip_fill: u32,
    /// Crisp ARGB border color for voice clip bars and legend chips.
    pub clip_border: u32,
    /// Solid pill background color for speaker name badges.
    pub badge_bg: u32,
    /// Contrast-safe (`>= 4.5:1`) text ink rendered on `badge_bg`.
    pub badge_ink: u32,
    /// High-contrast text color rendered directly on dark panels (`#1B1E25`).
    pub text_tint: u32,
}

/// Resolved voice segment ready for timeline rendering, sub-lane stacking, and hover inspection.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedVoiceSegment {
    pub shot_id: String,
    pub line_id: String,
    pub speaker_raw: String,
    pub voice_id: String,
    pub text_preview: String,
    pub style: SpeakerStyle,
    pub start_frame: u32,
    pub end_frame: u32,
    pub shot_end_frame: u32,
    pub start_frac: f32,
    pub end_frac: f32,
    pub shot_end_frac: f32,
    pub start_sec: f64,
    pub end_sec: f64,
    pub has_audio_duration: bool,
    pub overflows_shot: bool,
    pub overlaps_other: bool,
    /// Vertical sub-lane index (`0` = primary row, `1` = stacked overlap row).
    pub sub_lane: u8,
}

// Fixed canonical dark-theme palette: `(wave_bar, clip_fill, text_tint)`.
const GOD_COLORS: (u32, u32, u32) = (0xFFFB_BF24, 0xFF3E_3112, 0xFFFF_DF80); // Gold
const NARRATOR_COLORS: (u32, u32, u32) = (0xFF94_A3B8, 0xFF26_2F3D, 0xFFCB_D5E1); // Slate / cool blue-gray
const NOAH_COLORS: (u32, u32, u32) = (0xFF5A_A9FF, 0xFF1A_2F4D, 0xFF93_C5FD); // Blue
const SHEM_COLORS: (u32, u32, u32) = (0xFF4A_DE80, 0xFF16_3827, 0xFF86_EFAC); // Green
const HAM_COLORS: (u32, u32, u32) = (0xFFFF_8438, 0xFF43_2312, 0xFFFD_BA74); // Orange
const JAPHETH_COLORS: (u32, u32, u32) = (0xFFC0_84FC, 0xFF31_1E47, 0xFFD8_B4FE); // Purple

/// Deterministic high-contrast fallback palette for non-canonical speakers:
/// `(wave_bar, clip_fill, text_tint)`. All have `>= 6.0:1` contrast against `DARK_WAVE_BG`.
const FALLBACK_PALETTE: [(u32, u32, u32); 8] = [
    (0xFF2D_D4BF, 0xFF13_3834, 0xFF5E_EAD4), // Teal
    (0xFFFB_7185, 0xFF44_1B25, 0xFFFD_A4AF), // Rose
    (0xFFA3_E635, 0xFF2B_3A12, 0xFFBE_F264), // Lime
    (0xFF38_BDF8, 0xFF13_3346, 0xFF7D_D3FC), // Sky
    (0xFFE8_79F9, 0xFF3D_1A44, 0xFFF0_ABFC), // Fuchsia
    (0xFF6E_E7B7, 0xFF16_382D, 0xFFA7_F3D0), // Mint
    (0xFFFC_A5A5, 0xFF42_2121, 0xFFFE_CACA), // Coral
    (0xFF81_8CF8, 0xFF21_244B, 0xFFA5_B4FC), // Periwinkle
];

/// Compute WCAG 2.1 relative luminance (`0.0..=1.0`) for an `0xAARRGGBB` color.
pub fn relative_luminance(argb: u32) -> f32 {
    fn channel(v: u32) -> f32 {
        let s = (v as f32) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    let r = channel((argb >> 16) & 0xFF);
    let g = channel((argb >> 8) & 0xFF);
    let b = channel(argb & 0xFF);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Compute WCAG 2.1 contrast ratio (`1.0..=21.0`) between two `0xAARRGGBB` colors.
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Pick the higher-contrast badge ink (`DARK_BADGE_INK` vs `LIGHT_BADGE_INK`) for `bg_argb`.
pub fn contrast_ink_for_bg(bg_argb: u32) -> u32 {
    if contrast_ratio(bg_argb, DARK_BADGE_INK) >= contrast_ratio(bg_argb, LIGHT_BADGE_INK) {
        DARK_BADGE_INK
    } else {
        LIGHT_BADGE_INK
    }
}

/// Blend `fg_argb` toward `bg_argb` at 36% opacity for muted waveform rendering.
pub fn dim_color_on_bg(fg_argb: u32, bg_argb: u32) -> u32 {
    let fr = (fg_argb >> 16) & 0xFF;
    let fg = (fg_argb >> 8) & 0xFF;
    let fb = fg_argb & 0xFF;
    let br = (bg_argb >> 16) & 0xFF;
    let bg = (bg_argb >> 8) & 0xFF;
    let bb = bg_argb & 0xFF;
    let r = (fr * 36 + br * 64) / 100;
    let g = (fg * 36 + bg * 64) / 100;
    let b = (fb * 36 + bb * 64) / 100;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn is_hangul_syllable(ch: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&ch)
}

/// Match a short 1-character Korean name (`셈`, `함`) only at word boundaries so words like
/// `"함께"` or `"셈하다"` do not false-positive.
fn matches_ko_word_exact_or_prefixed(raw: &str, needle: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed == needle {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix(needle) {
        if let Some(next) = rest.chars().next() {
            if !is_hangul_syllable(next) && !next.is_ascii_alphanumeric() {
                return true;
            }
        }
    }
    // Also match inside whitespace/punctuation-delimited tokens (e.g. "화자: 셈")
    trimmed
        .split(|c: char| !is_hangul_syllable(c) && !c.is_ascii_alphanumeric())
        .any(|tok| tok == needle)
}

fn has_ascii_token(raw_lower: &str, target: &str) -> bool {
    raw_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == target)
}

fn match_canonical_from_text(raw: &str) -> Option<SpeakerRole> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();

    // 1. God (하나님 / 여호와 / 야훼 / 주님 / God / Yahweh / Jehovah / Lord / Divine)
    if trimmed.contains("하나님")
        || trimmed.contains("여호와")
        || trimmed.contains("야훼")
        || trimmed.contains("주님")
        || low == "the lord"
        || has_ascii_token(&low, "god")
        || has_ascii_token(&low, "yahweh")
        || has_ascii_token(&low, "jehovah")
        || has_ascii_token(&low, "lord")
        || has_ascii_token(&low, "divine")
    {
        return Some(SpeakerRole::God);
    }

    // 2. Narrator (내레이터 / 내레이션 / 해설 / 낭독 / 나레이터 / Narrator / Narration)
    if trimmed.contains("내레이터")
        || trimmed.contains("내레이션")
        || trimmed.contains("나레이터")
        || trimmed.contains("나레이션")
        || trimmed.contains("해설")
        || trimmed.contains("낭독")
        || has_ascii_token(&low, "narrator")
        || has_ascii_token(&low, "narration")
        || has_ascii_token(&low, "narr")
    {
        return Some(SpeakerRole::Narrator);
    }

    // 3. Noah (노아 / Noah)
    if trimmed.contains("노아") || has_ascii_token(&low, "noah") {
        return Some(SpeakerRole::Noah);
    }

    // 4. Shem (셈 / Shem)
    if matches_ko_word_exact_or_prefixed(trimmed, "셈") || has_ascii_token(&low, "shem") {
        return Some(SpeakerRole::Shem);
    }

    // 5. Ham (함 / Ham — word-bounded so "abraham" or "함께" never match)
    if matches_ko_word_exact_or_prefixed(trimmed, "함") || has_ascii_token(&low, "ham") {
        return Some(SpeakerRole::Ham);
    }

    // 6. Japheth (야벳 / Japheth)
    if trimmed.contains("야벳") || has_ascii_token(&low, "japheth") {
        return Some(SpeakerRole::Japheth);
    }

    None
}

/// Returns `true` when `speaker` is empty or a generic placeholder / bare voice code
/// (so `voice_id` should be consulted as fallback).
fn is_generic_or_id_speaker(speaker: &str) -> bool {
    let trimmed = speaker.trim();
    if trimmed.is_empty() {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "unknown" | "speaker" | "voice" | "default" | "char" | "character" | "line" | "none" | "-"
    ) {
        return true;
    }
    // Pure short voice/slot codes like "f12", "f48", "v1", "spk_01", "line_02"
    if (low.starts_with('f') || low.starts_with('v') || low.starts_with('s'))
        && low.len() <= 4
        && low[1..].chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    low.starts_with("speaker_") || low.starts_with("voice_") || low.starts_with("spk_")
}

/// Classify a speaker into its canonical `SpeakerRole`, using `speaker` first and
/// falling back to `voice_id` when `speaker` is blank, generic, or an unmapped ID.
pub fn classify_speaker_role(speaker: &str, voice_id: &str) -> SpeakerRole {
    if let Some(role) = match_canonical_from_text(speaker) {
        return role;
    }
    let spk_trimmed = speaker.trim();
    if is_generic_or_id_speaker(spk_trimmed) {
        if let Some(role) = match_canonical_from_text(voice_id) {
            return role;
        }
        if spk_trimmed.is_empty() && voice_id.trim().is_empty() {
            return SpeakerRole::Narrator;
        }
    } else if let Some(vid_role) = match_canonical_from_text(voice_id) {
        // Never collapse a named custom speaker (e.g. "아담") into Narrator just because
        // it shares a placeholder narrator voice_id, but do honor explicit canonical character voices
        // when speaker is a raw character ID (`chr_*`).
        if spk_trimmed.to_ascii_lowercase().starts_with("chr_")
            && vid_role != SpeakerRole::Narrator
        {
            return vid_role;
        }
    }
    SpeakerRole::Other
}

fn canonical_display_name(role: SpeakerRole, lang_code: &str) -> &'static str {
    let is_ko = lang_code.eq_ignore_ascii_case("ko") || lang_code.starts_with("ko");
    match (role, is_ko) {
        (SpeakerRole::God, true) => "하나님",
        (SpeakerRole::God, false) => "God",
        (SpeakerRole::Narrator, true) => "내레이터",
        (SpeakerRole::Narrator, false) => "Narrator",
        (SpeakerRole::Noah, true) => "노아",
        (SpeakerRole::Noah, false) => "Noah",
        (SpeakerRole::Shem, true) => "셈",
        (SpeakerRole::Shem, false) => "Shem",
        (SpeakerRole::Ham, true) => "함",
        (SpeakerRole::Ham, false) => "Ham",
        (SpeakerRole::Japheth, true) => "야벳",
        (SpeakerRole::Japheth, false) => "Japheth",
        (SpeakerRole::Other, true) => "화자",
        (SpeakerRole::Other, false) => "Speaker",
    }
}

fn canonical_key_for_role(role: SpeakerRole) -> &'static str {
    match role {
        SpeakerRole::God => "god",
        SpeakerRole::Narrator => "narrator",
        SpeakerRole::Noah => "noah",
        SpeakerRole::Shem => "shem",
        SpeakerRole::Ham => "ham",
        SpeakerRole::Japheth => "japheth",
        SpeakerRole::Other => "other",
    }
}

fn build_style(
    role: SpeakerRole,
    canonical_key: String,
    display_name: String,
    (wave_bar, clip_fill, text_tint): (u32, u32, u32),
) -> SpeakerStyle {
    SpeakerStyle {
        role,
        canonical_key,
        display_name,
        wave_bar,
        wave_bar_muted: dim_color_on_bg(wave_bar, DARK_WAVE_BG),
        clip_fill,
        clip_border: wave_bar,
        badge_bg: wave_bar,
        badge_ink: contrast_ink_for_bg(wave_bar),
        text_tint,
    }
}

/// Resolve deterministic dark-theme `SpeakerStyle` from `speaker` and optional `voice_id`.
pub fn resolve_speaker_style(speaker: &str, voice_id: &str, lang_code: &str) -> SpeakerStyle {
    let role = classify_speaker_role(speaker, voice_id);
    match role {
        SpeakerRole::God => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            GOD_COLORS,
        ),
        SpeakerRole::Narrator => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            NARRATOR_COLORS,
        ),
        SpeakerRole::Noah => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            NOAH_COLORS,
        ),
        SpeakerRole::Shem => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            SHEM_COLORS,
        ),
        SpeakerRole::Ham => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            HAM_COLORS,
        ),
        SpeakerRole::Japheth => build_style(
            role,
            canonical_key_for_role(role).to_string(),
            canonical_display_name(role, lang_code).to_string(),
            JAPHETH_COLORS,
        ),
        SpeakerRole::Other => {
            let clean_label = if !speaker.trim().is_empty() && !is_generic_or_id_speaker(speaker) {
                speaker.trim().to_string()
            } else if !voice_id.trim().is_empty() {
                voice_id.trim().to_string()
            } else if !speaker.trim().is_empty() {
                speaker.trim().to_string()
            } else {
                canonical_display_name(SpeakerRole::Other, lang_code).to_string()
            };
            let norm_key = clean_label.to_ascii_lowercase();
            let idx = (fnv1a_64(norm_key.as_bytes()) as usize) % FALLBACK_PALETTE.len();
            build_style(
                SpeakerRole::Other,
                format!("other:{norm_key}"),
                clean_label,
                FALLBACK_PALETTE[idx],
            )
        }
    }
}

/// Resolve `SpeakerStyle` with `ProjectV4` character sheet lookup for custom `chr_*` IDs.
pub fn resolve_speaker_style_in_project(
    project: &ProjectV4,
    speaker: &str,
    voice_id: &str,
    lang_code: &str,
) -> SpeakerStyle {
    let mut style = resolve_speaker_style(speaker, voice_id, lang_code);
    if style.role == SpeakerRole::Other {
        let raw = speaker.trim();
        if !raw.is_empty() {
            if let Some(sh) = project.sheets.iter().find(|s| {
                s.character_id.eq_ignore_ascii_case(raw) || s.id.eq_ignore_ascii_case(raw)
            }) {
                let sheet_name = vcue_model::sheet_display_name(project, sh, lang_code);
                if !sheet_name.trim().is_empty() {
                    style = resolve_speaker_style(&sheet_name, voice_id, lang_code);
                }
            }
        }
    }
    style
}

/// Collect unique active voiced speakers across the chapter in canonical legend order:
/// `하나님 -> 내레이터 -> 노아 -> 셈 -> 함 -> 야벳 -> other speakers (sorted)`.
pub fn collect_chapter_speaker_legend(project: &ProjectV4, lang_code: &str) -> Vec<SpeakerStyle> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut styles: Vec<SpeakerStyle> = Vec::new();

    // 1. Prefer voiced lines actually assigned to chapter shots in timeline order
    for sid in &project.chapter.shot_ids {
        let Some(shot) = project.shot(sid) else {
            continue;
        };
        for lref in &shot.lines {
            let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) else {
                continue;
            };
            let st =
                resolve_speaker_style_in_project(project, &line.speaker, &line.voice_id, lang_code);
            if seen.insert(st.canonical_key.clone()) {
                styles.push(st);
            }
        }
    }

    // 2. Include any remaining voiced lines in `project.lines` (useful on Sound tab or pre-assignment)
    if styles.is_empty() {
        for line in &project.lines {
            if line.subtitle_only {
                continue;
            }
            let st =
                resolve_speaker_style_in_project(project, &line.speaker, &line.voice_id, lang_code);
            if seen.insert(st.canonical_key.clone()) {
                styles.push(st);
            }
        }
    }

    styles.sort_by(|a, b| {
        a.role
            .cmp(&b.role)
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    styles
}

/// Build sorted `ResolvedVoiceSegment`s with sub-lane stacking (`0` or `1`) and overlap/overflow
/// flags from precomputed `WaveVoiceSegment`s, falling back to in-memory `project` + `tl` +
/// `line_audio_cache` (zero disk I/O) when `wave_segments` is empty.
pub fn resolve_voice_segments(
    project: &ProjectV4,
    tl: &ChapterTimeline,
    wave_segments: &[WaveVoiceSegment],
    line_audio_cache: &BTreeMap<String, LineAudioPreview>,
    lang_code: &str,
) -> Vec<ResolvedVoiceSegment> {
    let total_frames = tl.total_frames().max(1);
    let total_f = total_frames as f32;
    let fps = project.chapter.fps.max(1);
    let fps_f = fps as f64;

    let mut out: Vec<ResolvedVoiceSegment> = if !wave_segments.is_empty() {
        wave_segments
            .iter()
            .map(|seg| {
                let style = resolve_speaker_style_in_project(
                    project,
                    &seg.speaker,
                    &seg.voice_id,
                    lang_code,
                );
                ResolvedVoiceSegment {
                    shot_id: seg.shot_id.clone(),
                    line_id: seg.line_id.clone(),
                    speaker_raw: seg.speaker.clone(),
                    voice_id: seg.voice_id.clone(),
                    text_preview: seg.text_preview.clone(),
                    style,
                    start_frame: seg.start_frame,
                    end_frame: seg.end_frame,
                    shot_end_frame: seg.shot_end_frame,
                    start_frac: seg.start_frac.clamp(0.0, 1.0),
                    end_frac: seg.end_frac.clamp(0.0, 1.0),
                    shot_end_frac: seg.shot_end_frac.clamp(0.0, 1.0),
                    start_sec: seg.start_sec,
                    end_sec: seg.end_sec,
                    has_audio_duration: seg.has_audio_duration,
                    overflows_shot: seg.overflows_shot,
                    overlaps_other: seg.overlaps_other,
                    sub_lane: 0,
                }
            })
            .collect()
    } else {
        let mut fallback = Vec::new();
        for span in &tl.spans {
            let Some(shot) = project.shot(&span.shot_id) else {
                continue;
            };
            let shot_end_frac = (span.global_end_excl as f32 / total_f).clamp(0.0, 1.0);
            for lref in &shot.lines {
                let Some(line) = project.line(&lref.line_id).filter(|l| !l.subtitle_only) else {
                    continue;
                };
                let start_f = span
                    .global_start
                    .saturating_add(lref.offset_frames.min(span.duration_frames));
                let cached_dur = line_audio_cache
                    .get(&line.id)
                    .filter(|p| p.has_real_wav && p.duration_sec > 0.0)
                    .map(|p| (p.duration_sec * fps_f).ceil().max(1.0) as u32);
                let has_audio_duration = cached_dur.is_some();
                let dur_f = cached_dur.unwrap_or_else(|| {
                    span.duration_frames
                        .saturating_sub(lref.offset_frames)
                        .max(1)
                });
                let raw_end_f = start_f.saturating_add(dur_f);
                let overflows_shot = has_audio_duration && raw_end_f > span.global_end_excl;
                let end_f = raw_end_f.min(total_frames);
                if end_f <= start_f {
                    continue;
                }
                let style = resolve_speaker_style_in_project(
                    project,
                    &line.speaker,
                    &line.voice_id,
                    lang_code,
                );
                fallback.push(ResolvedVoiceSegment {
                    shot_id: span.shot_id.clone(),
                    line_id: line.id.clone(),
                    speaker_raw: line.speaker.clone(),
                    voice_id: line.voice_id.clone(),
                    text_preview: line.text.trim().chars().take(48).collect(),
                    style,
                    start_frame: start_f,
                    end_frame: end_f,
                    shot_end_frame: span.global_end_excl,
                    start_frac: (start_f as f32 / total_f).clamp(0.0, 1.0),
                    end_frac: (end_f as f32 / total_f).clamp(0.0, 1.0),
                    shot_end_frac,
                    start_sec: (start_f as f64) / fps_f,
                    end_sec: (end_f as f64) / fps_f,
                    has_audio_duration,
                    overflows_shot,
                    overlaps_other: false,
                    sub_lane: 0,
                });
            }
        }
        fallback
    };

    out.sort_by_key(|s| (s.start_frame, s.end_frame));

    // Re-verify pairwise overlaps and assign 2-row sub-lanes so overlapping clips stack visibly.
    let mut lane0_end = 0u32;
    let mut lane1_end = 0u32;
    for i in 0..out.len() {
        for j in (i + 1)..out.len() {
            if out[j].start_frame >= out[i].end_frame {
                break;
            }
            if out[i].start_frame < out[j].end_frame {
                out[i].overlaps_other = true;
                out[j].overlaps_other = true;
            }
        }
        let s = out[i].start_frame;
        let e = out[i].end_frame;
        if s >= lane0_end {
            out[i].sub_lane = 0;
            lane0_end = e;
        } else if s >= lane1_end {
            out[i].sub_lane = 1;
            lane1_end = e;
        } else if lane0_end <= lane1_end {
            out[i].sub_lane = 0;
            lane0_end = lane0_end.max(e);
        } else {
            out[i].sub_lane = 1;
            lane1_end = lane1_end.max(e);
        }
    }

    out
}

/// Compute merged `(start_frac, end_frac)` intervals where 2 or more voice segments overlap.
pub fn compute_overlap_intervals(segments: &[ResolvedVoiceSegment]) -> Vec<(f32, f32)> {
    let mut raw: Vec<(f32, f32)> = Vec::new();
    for i in 0..segments.len() {
        for j in (i + 1)..segments.len() {
            if segments[j].start_frame >= segments[i].end_frame {
                break;
            }
            let s = segments[i].start_frac.max(segments[j].start_frac);
            let e = segments[i].end_frac.min(segments[j].end_frac);
            if e > s {
                raw.push((s, e));
            }
        }
    }
    if raw.is_empty() {
        return raw;
    }
    raw.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

/// Resolve the active speaker's `wave_bar` color for the currently displayed shot & frame
/// (used for the subtle left accent stripe on Watch-tab live subtitles).
pub fn active_shot_speaker_color(
    project: &ProjectV4,
    shot: &vcue_model::Shot,
    playhead_frame: u32,
    lang_code: &str,
) -> Option<u32> {
    let mut timed: Vec<(u32, usize, &vcue_model::Line)> = shot
        .lines
        .iter()
        .enumerate()
        .filter_map(|(i, lr)| {
            let line = project.line(&lr.line_id)?;
            (!line.text.trim().is_empty()).then_some((lr.offset_frames, i, line))
        })
        .collect();
    timed.sort_by_key(|&(off, i, _)| (off, i));
    let active_line = timed
        .iter()
        .rev()
        .find(|&&(off, _, _)| off <= playhead_frame)
        .or_else(|| timed.first())
        .map(|&(_, _, l)| l)?;
    Some(
        resolve_speaker_style_in_project(project, &active_line.speaker, &active_line.voice_id, lang_code)
            .wave_bar,
    )
}

