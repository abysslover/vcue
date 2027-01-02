//! Unified 0-based (`0 .. N-1`) chapter timeline, exact integer frame-stepping clock,
//! and standardized review reference formatter/parser for V7 Continuous Chapter Review Player.

use serde::{Deserialize, Serialize};
use vcue_model::ProjectV4;

/// Single shot span inside a continuous 0-based chapter timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterTimelineSpan {
    pub shot_index: usize,
    pub shot_id: String,
    pub shot_title: String,
    pub global_start: u32,
    pub global_end_excl: u32,
    pub duration_frames: u32,
    pub selected_take_id: Option<String>,
    pub has_video: bool,
    pub has_first_frame: bool,
    pub approved: bool,
}

/// Flattened 0-based chapter timeline built in O(N) from [`ProjectV4`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChapterTimeline {
    pub spans: Vec<ChapterTimelineSpan>,
    pub total_frames: u32,
    pub fps: u32,
}

impl ChapterTimeline {
    /// Build a continuous 0-based timeline across `project.chapter.shot_ids`.
    pub fn from_project(project: &ProjectV4) -> Self {
        let mut spans = Vec::with_capacity(project.chapter.shot_ids.len());
        let mut cursor: u32 = 0;

        for (shot_index, sid) in project.chapter.shot_ids.iter().enumerate() {
            let Some(shot) = project.shot(sid) else {
                continue;
            };
            let dur = shot.duration_frames.max(1);
            let has_video = shot
                .selected_take_id
                .as_deref()
                .and_then(|tid| project.take(tid))
                .is_some_and(|t| !t.video.path.trim().is_empty());
            let has_first_frame = shot.approved_first_frame().is_some()
                || shot.selected_first_frame().is_some()
                || !shot.first_frames.is_empty();
            let global_end_excl = cursor.saturating_add(dur);
            spans.push(ChapterTimelineSpan {
                shot_index,
                shot_id: shot.id.clone(),
                shot_title: shot.title.clone(),
                global_start: cursor,
                global_end_excl,
                duration_frames: dur,
                selected_take_id: shot.selected_take_id.clone(),
                has_video,
                has_first_frame,
                approved: shot.is_selected_approved(),
            });
            cursor = global_end_excl;
        }

        Self {
            spans,
            total_frames: cursor,
            fps: project.chapter.fps.max(1),
        }
    }

    pub fn total_frames(&self) -> u32 { self.total_frames }
    pub fn is_empty(&self) -> bool { self.spans.is_empty() || self.total_frames == 0 }
    pub fn len(&self) -> usize { self.spans.len() }
    /// Maximum valid 0-based global frame index (`total_frames - 1`, or `0` if empty).
    pub fn max_global_frame(&self) -> u32 { self.total_frames.saturating_sub(1) }
    /// Clamp a global frame index into valid 0-based bounds `[0 .. total_frames - 1]`.
    pub fn clamp_global(&self, frame: u32) -> u32 {
        if self.total_frames == 0 { 0 } else { frame.min(self.total_frames - 1) }
    }

    /// Locate a 0-based `global_frame` in O(log N) -> `(shot_index, local_frame_0based, span)`.
    /// Returns `None` if the timeline is empty or `global_frame >= total_frames`.
    pub fn locate_global(&self, global_frame: u32) -> Option<(usize, u32, &ChapterTimelineSpan)> {
        if self.spans.is_empty() || global_frame >= self.total_frames {
            return None;
        }
        let pos = self
            .spans
            .partition_point(|s| s.global_end_excl <= global_frame);
        let span = self.spans.get(pos)?;
        let local = global_frame.saturating_sub(span.global_start);
        Some((span.shot_index, local, span))
    }

    /// Locate `global_frame` after clamping into valid 0-based bounds.
    pub fn locate_global_clamped(
        &self,
        global_frame: u32,
    ) -> Option<(usize, u32, &ChapterTimelineSpan)> {
        if self.is_empty() {
            return None;
        }
        self.locate_global(self.clamp_global(global_frame))
    }

    /// Convert `(shot_index, local_frame_0based)` into a 0-based global frame index.
    pub fn global_of(&self, shot_index: usize, local_frame: u32) -> u32 {
        let Some(span) = self.span(shot_index) else {
            return 0;
        };
        let clamped_local = local_frame.min(span.duration_frames.saturating_sub(1));
        span.global_start.saturating_add(clamped_local)
    }

    /// Return the span for `shot_index` (in chapter order).
    pub fn span(&self, shot_index: usize) -> Option<&ChapterTimelineSpan> {
        self.spans
            .iter()
            .find(|s| s.shot_index == shot_index)
            .or_else(|| self.spans.get(shot_index))
    }

    /// Find a shot span by exact ID, normalized suffix (e.g. `A4-03a` -> `gen09.a4.03a`),
    /// `#N` 1-based shot number, or title prefix/substring.
    pub fn find_shot(&self, query: &str) -> Option<&ChapterTimelineSpan> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        if let Some(rest) = q.strip_prefix('#') {
            if let Ok(one_based) = rest.parse::<usize>() {
                if one_based >= 1 {
                    return self.spans.get(one_based - 1);
                }
            }
        }
        // 1. Exact case-insensitive shot_id match
        if let Some(s) = self
            .spans
            .iter()
            .find(|s| s.shot_id.eq_ignore_ascii_case(q))
        {
            return Some(s);
        }
        // 2. Normalized token exact or suffix match (handles `A4-03a` -> `gen09.a4.03a`)
        let q_tokens = normalize_id_tokens(q);
        if !q_tokens.is_empty() {
            if let Some(s) = self
                .spans
                .iter()
                .find(|s| normalize_id_tokens(&s.shot_id) == q_tokens)
            {
                return Some(s);
            }
            if let Some(s) = self.spans.iter().find(|s| {
                let st = normalize_id_tokens(&s.shot_id);
                st.len() >= q_tokens.len() && st[st.len() - q_tokens.len()..] == q_tokens[..]
            }) {
                return Some(s);
            }
            let q_flat: String = q_tokens.concat();
            if let Some(s) = self.spans.iter().find(|s| {
                let sf: String = normalize_id_tokens(&s.shot_id).concat();
                sf == q_flat || sf.ends_with(&q_flat)
            }) {
                return Some(s);
            }
        }
        // 3. Title case-insensitive prefix/substring fallback
        let ql = q.to_ascii_lowercase();
        self.spans
            .iter()
            .find(|s| s.shot_title.to_ascii_lowercase().starts_with(&ql))
            .or_else(|| {
                self.spans
                    .iter()
                    .find(|s| s.shot_title.to_ascii_lowercase().contains(&ql))
            })
    }
}

fn normalize_id_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_ascii_lowercase())
        .collect()
}

/// Loop mode for continuous V7 chapter review playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReviewLoopMode {
    /// Continuous playback across the entire chapter `[0 .. total_frames - 1]`.
    #[default]
    Chapter,
    /// Loop only the active shot `[shot_start .. shot_end - 1]`.
    CurrentShot,
    /// Inclusive 0-based global range `[start_global ..= end_global]` (supports cross-shot ranges).
    Range { start_global: u32, end_global: u32 },
}

impl ReviewLoopMode {
    /// Compute inclusive 0-based global frame bounds `(lo, hi)` for this loop mode.
    pub fn bounds(&self, timeline: &ChapterTimeline, active_shot_index: usize) -> (u32, u32) {
        if timeline.is_empty() {
            return (0, 0);
        }
        match *self {
            Self::Chapter => (0, timeline.max_global_frame()),
            Self::CurrentShot => timeline
                .span(active_shot_index)
                .map(|s| (s.global_start, s.global_end_excl.saturating_sub(1)))
                .unwrap_or((0, timeline.max_global_frame())),
            Self::Range {
                start_global,
                end_global,
            } => {
                let a = timeline.clamp_global(start_global);
                let b = timeline.clamp_global(end_global);
                (a.min(b), a.max(b))
            }
        }
    }

    pub fn code(&self) -> u8 {
        match self {
            Self::Chapter => 0,
            Self::CurrentShot => 1,
            Self::Range { .. } => 2,
        }
    }
}

/// Discrete review playback speeds supporting exact integer frame stepping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlaybackSpeed {
    #[default]
    X1,
    Half,
    Quarter,
    Eighth,
}

impl PlaybackSpeed {
    pub const ALL: [PlaybackSpeed; 4] = [
        PlaybackSpeed::X1,
        PlaybackSpeed::Half,
        PlaybackSpeed::Quarter,
        PlaybackSpeed::Eighth,
    ];

    pub fn factor(self) -> f64 {
        match self {
            Self::X1 => 1.0,
            Self::Half => 0.5,
            Self::Quarter => 0.25,
            Self::Eighth => 0.125,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::X1 => "1x",
            Self::Half => "1/2x",
            Self::Quarter => "1/4x",
            Self::Eighth => "1/8x",
        }
    }

    pub fn is_realtime(self) -> bool {
        matches!(self, Self::X1)
    }

    pub fn code(self) -> u8 {
        match self {
            Self::X1 => 0,
            Self::Half => 1,
            Self::Quarter => 2,
            Self::Eighth => 3,
        }
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::X1,
            1 => Self::Half,
            2 => Self::Quarter,
            _ => Self::Eighth,
        }
    }
}

/// Exact integer frame-stepping accumulator for review playback.
///
/// Advances strictly `1` integer frame per `1.0 / (fps * speed)` without ever skipping frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReviewClock {
    pub speed: PlaybackSpeed,
    pub accum_sec: f64,
}

impl Default for ReviewClock {
    fn default() -> Self {
        Self::new(PlaybackSpeed::X1)
    }
}

impl ReviewClock {
    pub fn new(speed: PlaybackSpeed) -> Self {
        Self {
            speed,
            accum_sec: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.accum_sec = 0.0;
    }

    pub fn set_speed(&mut self, speed: PlaybackSpeed) {
        if self.speed != speed {
            self.speed = speed;
            self.accum_sec = 0.0;
        }
    }

    /// Advance by `dt_sec` within inclusive 0-based `bounds = (lo, hi)`.
    ///
    /// Guarantees strictly 1-frame stepping per interval `1.0 / (fps * speed)` with zero frame
    /// skipping at `1x`, `1/2x`, `1/4x`, and `1/8x`.
    pub fn step_dt(
        &mut self,
        dt_sec: f64,
        fps: u32,
        current_global: u32,
        bounds: (u32, u32),
    ) -> u32 {
        let (lo, hi) = if bounds.0 <= bounds.1 {
            bounds
        } else {
            (bounds.1, bounds.0)
        };
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return current_global.clamp(lo, hi);
        }
        let interval = 1.0 / ((fps.max(1) as f64) * self.speed.factor());
        self.accum_sec += dt_sec;
        if self.accum_sec + 1e-9 >= interval {
            self.accum_sec = (self.accum_sec - interval).clamp(0.0, interval * 0.999);
            if lo == hi {
                return lo;
            }
            if current_global < lo || current_global >= hi {
                lo
            } else {
                current_global.saturating_add(1)
            }
        } else {
            current_global.clamp(lo, hi)
        }
    }
}

/// Parsed target from [`parse_review_ref`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReviewJump {
    pub global_frame: u32,
    pub shot_index: usize,
    pub local_frame: u32,
    pub range: Option<(u32, u32)>,
}

/// Format a standardized 0-based review reference string for clipboard copy & sharing:
/// - Single frame: `<shot_id> <local>f/<dur> (global <G>, take <take_id_or_none>)`
/// - Same-shot range: `<shot_id> <local_start>~<local_end>f (global <G1>~<G2>, take <take_id_or_none>)`
/// - Cross-shot range: `<shotA>:<lA>~<shotB>:<lB> (global <G1>~<G2>, takes <tA>..<tB>)`
pub fn format_review_ref(
    timeline: &ChapterTimeline,
    global_frame: u32,
    range: Option<(u32, u32)>,
) -> String {
    if timeline.is_empty() {
        return "none 0f/0 (global 0, take none)".to_string();
    }
    if let Some((raw_a, raw_b)) = range {
        let g1 = timeline.clamp_global(raw_a.min(raw_b));
        let g2 = timeline.clamp_global(raw_a.max(raw_b));
        if let (Some((_, l1, s1)), Some((_, l2, s2))) =
            (timeline.locate_global(g1), timeline.locate_global(g2))
        {
            let t1 = s1.selected_take_id.as_deref().unwrap_or("none");
            if s1.shot_index == s2.shot_index {
                return format!(
                    "{} {}~{}f (global {}~{}, take {})",
                    s1.shot_id, l1, l2, g1, g2, t1
                );
            }
            let t2 = s2.selected_take_id.as_deref().unwrap_or("none");
            return format!(
                "{}:{}~{}:{} (global {}~{}, takes {}..{})",
                s1.shot_id, l1, s2.shot_id, l2, g1, g2, t1, t2
            );
        }
    }
    let g = timeline.clamp_global(global_frame);
    if let Some((_, local, span)) = timeline.locate_global(g) {
        let take = span.selected_take_id.as_deref().unwrap_or("none");
        format!(
            "{} {}f/{} (global {}, take {})",
            span.shot_id, local, span.duration_frames, g, take
        )
    } else {
        format!("global {g}")
    }
}

fn parse_frame_number(raw: &str) -> Option<u32> {
    let mut s = raw.trim();
    if let Some((head, _)) = s.split_once('/') {
        s = head.trim();
    }
    s = s.trim_start_matches('#');
    s = s.trim_end_matches(['f', 'F']);
    if s.is_empty() {
        return None;
    }
    s.parse::<u32>().ok()
}

fn parse_range_pair(raw: &str) -> Option<(u32, u32)> {
    let (a, b) = raw.split_once('~')?;
    Some((parse_frame_number(a)?, parse_frame_number(b)?))
}

fn parse_global_paren_fallback(input: &str, timeline: &ChapterTimeline) -> Option<ParsedReviewJump> {
    let lower = input.to_ascii_lowercase();
    let idx = lower.find("global")?;
    let rest = input[idx + "global".len()..].trim_start();
    let token = rest
        .split(|c: char| c == ',' || c == ')' || c.is_whitespace())
        .next()?
        .trim();
    if let Some((a, b)) = parse_range_pair(token) {
        let g1 = timeline.clamp_global(a.min(b));
        let g2 = timeline.clamp_global(a.max(b));
        let (shot_index, local_frame, _) = timeline.locate_global(g1)?;
        return Some(ParsedReviewJump {
            global_frame: g1,
            shot_index,
            local_frame,
            range: Some((g1, g2)),
        });
    }
    let g = timeline.clamp_global(parse_frame_number(token)?);
    let (shot_index, local_frame, _) = timeline.locate_global(g)?;
    Some(ParsedReviewJump {
        global_frame: g,
        shot_index,
        local_frame,
        range: None,
    })
}

/// Parse a 0-based jump target or copied review reference into a [`ParsedReviewJump`].
///
/// Accepts:
/// - Bare global frame: `"7867"`, `"#7867"`, `"7867f"`, `"global 7867"`
/// - Bare global range: `"7867~7890"`, `"global 7867~7890"`
/// - Shot + local frame: `"A4-03a:57"`, `"gen09.a4.03a 57f/158 (global 7867, take take_01)"`
/// - Same-shot range: `"gen09.a4.03a 57~80f"`, `"gen09.a4.03a:57~80"`
/// - Cross-shot range: `"gen09.a4.03a:20~gen09.a4.04:4 (global 20~28, takes t1..t2)"`
/// - Bare shot ID: `"A4-03a"` (jumps to local frame `0`)
pub fn parse_review_ref(input: &str, timeline: &ChapterTimeline) -> Option<ParsedReviewJump> {
    if timeline.is_empty() {
        return None;
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip optional trailing parenthetical metadata, keeping full string for fallback.
    let head = trimmed
        .split_once('(')
        .map(|(h, _)| h.trim())
        .unwrap_or(trimmed);

    // 1. Bare global frame or bare global range (with optional `global ` prefix)
    let bare = head
        .strip_prefix("global ")
        .or_else(|| head.strip_prefix("GLOBAL "))
        .unwrap_or(head)
        .trim();
    if let Some((a, b)) = parse_range_pair(bare) {
        let g1 = timeline.clamp_global(a.min(b));
        let g2 = timeline.clamp_global(a.max(b));
        let (shot_index, local_frame, _) = timeline.locate_global(g1)?;
        return Some(ParsedReviewJump {
            global_frame: g1,
            shot_index,
            local_frame,
            range: Some((g1, g2)),
        });
    }
    if let Some(g_raw) = parse_frame_number(bare) {
        let g = timeline.clamp_global(g_raw);
        let (shot_index, local_frame, _) = timeline.locate_global(g)?;
        return Some(ParsedReviewJump {
            global_frame: g,
            shot_index,
            local_frame,
            range: None,
        });
    }

    // 2. Cross-shot range `<shotA>:<lA>~<shotB>:<lB>`
    if let Some((left, right)) = head.split_once('~') {
        if let (Some((shot_a_q, la_s)), Some((shot_b_q, lb_s))) =
            (left.trim().rsplit_once(':'), right.trim().rsplit_once(':'))
        {
            if let (Some(span_a), Some(span_b), Some(la), Some(lb)) = (
                timeline.find_shot(shot_a_q),
                timeline.find_shot(shot_b_q),
                parse_frame_number(la_s),
                parse_frame_number(lb_s),
            ) {
                let g1 = timeline.global_of(span_a.shot_index, la);
                let g2 = timeline.global_of(span_b.shot_index, lb);
                let (lo, hi) = (g1.min(g2), g1.max(g2));
                let (shot_index, local_frame, _) = timeline.locate_global(lo)?;
                return Some(ParsedReviewJump {
                    global_frame: lo,
                    shot_index,
                    local_frame,
                    range: Some((lo, hi)),
                });
            }
        }
    }

    // 3. Shot + frame/range with `:` separator (e.g. `A4-03a:57` or `A4-03a:57~80f`)
    if let Some((shot_q, frame_spec)) = head.rsplit_once(':') {
        if let Some(span) = timeline.find_shot(shot_q) {
            if let Some((l1, l2)) = parse_range_pair(frame_spec) {
                let g1 = timeline.global_of(span.shot_index, l1);
                let g2 = timeline.global_of(span.shot_index, l2);
                let (lo, hi) = (g1.min(g2), g1.max(g2));
                let (shot_index, local_frame, _) = timeline.locate_global(lo)?;
                return Some(ParsedReviewJump {
                    global_frame: lo,
                    shot_index,
                    local_frame,
                    range: Some((lo, hi)),
                });
            }
            if let Some(local) = parse_frame_number(frame_spec) {
                let g = timeline.global_of(span.shot_index, local);
                let (shot_index, local_frame, _) = timeline.locate_global(g)?;
                return Some(ParsedReviewJump {
                    global_frame: g,
                    shot_index,
                    local_frame,
                    range: None,
                });
            }
        }
    }

    // 4. Shot + whitespace + frame/range (e.g. `gen09.a4.03a 57f/158` or `gen09.a4.03a 57~80f`)
    let mut parts = head.split_whitespace();
    if let (Some(shot_q), Some(frame_spec)) = (parts.next(), parts.next()) {
        if let Some(span) = timeline.find_shot(shot_q) {
            if let Some((l1, l2)) = parse_range_pair(frame_spec) {
                let g1 = timeline.global_of(span.shot_index, l1);
                let g2 = timeline.global_of(span.shot_index, l2);
                let (lo, hi) = (g1.min(g2), g1.max(g2));
                let (shot_index, local_frame, _) = timeline.locate_global(lo)?;
                return Some(ParsedReviewJump {
                    global_frame: lo,
                    shot_index,
                    local_frame,
                    range: Some((lo, hi)),
                });
            }
            if let Some(local) = parse_frame_number(frame_spec) {
                let g = timeline.global_of(span.shot_index, local);
                let (shot_index, local_frame, _) = timeline.locate_global(g)?;
                return Some(ParsedReviewJump {
                    global_frame: g,
                    shot_index,
                    local_frame,
                    range: None,
                });
            }
        }
    }

    // 5. Bare shot ID -> start of shot (local frame 0)
    if let Some(span) = timeline.find_shot(head) {
        return Some(ParsedReviewJump {
            global_frame: span.global_start,
            shot_index: span.shot_index,
            local_frame: 0,
            range: None,
        });
    }

    // 6. Parenthetical `(global ...)` fallback
    parse_global_paren_fallback(trimmed, timeline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcue_model::{
        Chapter, FileRef, ProjectV4, QualityTier, Shot, Take, TakeOrigin, SCHEMA_PROJECT_V4,
    };

    fn mk_shot(id: &str, title: &str, dur: u32, take: Option<&str>, approved: bool, tier: QualityTier) -> Shot {
        Shot {
            id: id.into(),
            title: title.into(),
            direction: "Scene".into(),
            duration_frames: dur,
            lines: Vec::new(),
            sheet_ids: Vec::new(),
            selected_take_id: take.map(Into::into),
            approved_take_id: if approved { take.map(Into::into) } else { None },
            quality_tier: tier,
            blocking: None,
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label: None, act_label: None,
        }
    }

    fn mk_take(id: &str, shot_id: &str, path: &str, frames: u32, tier: QualityTier) -> Take {
        Take {
            id: id.into(),
            shot_id: shot_id.into(),
            origin: TakeOrigin::Imported,
            quality_tier: Some(tier),
            video: FileRef { path: path.into(), sha256: "a".repeat(64) },
            in_frame: 0,
            frame_count: frames,
            parent_take_id: None,
            repair_id: None,
            recipe: None,
            first_frame_sha256: None,
        }
    }

    fn sample_project() -> ProjectV4 {
        ProjectV4 {
            schema: SCHEMA_PROJECT_V4.to_string(),
            chapter: Chapter {
                schema: SCHEMA_PROJECT_V4.to_string(),
                id: "gen_09".to_string(),
                title: "Genesis 9".to_string(),
                fps: 24,
                width: 1280,
                height: 720,
                shot_ids: vec![
                    "gen09.a4.03a".to_string(),
                    "gen09.a4.04".to_string(),
                    "gen09.a4.05".to_string(),
                ],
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
                mk_shot("gen09.a4.03a", "Ark Door Opens", 158, Some("take_01"), true, QualityTier::Standard),
                mk_shot("gen09.a4.04", "Rainbow Arc", 120, Some("take_02"), false, QualityTier::Highlight),
                mk_shot("gen09.a4.05", "Silent Slate", 48, None, false, QualityTier::Draft),
            ],
            takes: vec![
                mk_take("take_01", "gen09.a4.03a", "media/takes/t1.mp4", 158, QualityTier::Standard),
                mk_take("take_02", "gen09.a4.04", "media/takes/t2.mp4", 120, QualityTier::Highlight),
            ],
            repairs: Vec::new(),
            sets: Vec::new(),
            objects: Vec::new(),
        }
    }

    #[test]
    fn timeline_locates_and_maps_zero_based_frames_accurately() {
        let p = sample_project();
        let tl = ChapterTimeline::from_project(&p);
        assert_eq!(tl.total_frames(), 158 + 120 + 48);
        assert_eq!(tl.clamp_global(9999), 325);
        assert!(tl.locate_global(326).is_none());

        let (s0, l0, sp0) = tl.locate_global(0).unwrap();
        assert_eq!((s0, l0, sp0.shot_id.as_str()), (0, 0, "gen09.a4.03a"));
        assert!(sp0.has_video && sp0.approved);

        let (s0_end, l0_end, _) = tl.locate_global(157).unwrap();
        assert_eq!((s0_end, l0_end), (0, 157));

        let (s1, l1, sp1) = tl.locate_global(158).unwrap();
        assert_eq!((s1, l1, sp1.shot_id.as_str()), (1, 0, "gen09.a4.04"));
        assert!(sp1.has_video && !sp1.approved);

        let (s2, l2, sp2) = tl.locate_global(278).unwrap();
        assert_eq!((s2, l2, sp2.shot_id.as_str()), (2, 0, "gen09.a4.05"));
        assert!(!sp2.has_video);

        assert_eq!(tl.global_of(1, 42), 200);
        assert_eq!(tl.global_of(2, 999), 325);
    }

    #[test]
    fn clock_steps_every_integer_frame_without_skipping_at_slow_speeds() {
        for (speed, ticks_per_frame) in [
            (PlaybackSpeed::X1, 1usize),
            (PlaybackSpeed::Half, 2usize),
            (PlaybackSpeed::Quarter, 4usize),
            (PlaybackSpeed::Eighth, 8usize),
        ] {
            let mut clk = ReviewClock::new(speed);
            let mut cur = 20u32;
            let bounds = (20, 28);
            let mut visited = vec![cur];
            let dt = 1.0 / 24.0;
            for _ in 0..(18 * ticks_per_frame) {
                let next = clk.step_dt(dt, 24, cur, bounds);
                if next != cur {
                    visited.push(next);
                    cur = next;
                }
            }
            let expected: Vec<u32> = (20..=28)
                .chain(20..=28)
                .chain(std::iter::once(20))
                .collect();
            assert_eq!(visited, expected, "speed={speed:?}");
        }
    }

    #[test]
    fn format_and_parse_review_ref_roundtrip_all_variants() {
        let p = sample_project();
        let tl = ChapterTimeline::from_project(&p);

        // Single frame roundtrip
        let s_ref = format_review_ref(&tl, 57, None);
        assert_eq!(s_ref, "gen09.a4.03a 57f/158 (global 57, take take_01)");
        let parsed = parse_review_ref(&s_ref, &tl).unwrap();
        assert_eq!(parsed.global_frame, 57);
        assert_eq!(parsed.shot_index, 0);
        assert_eq!(parsed.local_frame, 57);
        assert_eq!(parsed.range, None);

        // Same-shot range roundtrip
        let r_ref = format_review_ref(&tl, 57, Some((57, 80)));
        assert_eq!(r_ref, "gen09.a4.03a 57~80f (global 57~80, take take_01)");
        let parsed_r = parse_review_ref(&r_ref, &tl).unwrap();
        assert_eq!(parsed_r.global_frame, 57);
        assert_eq!(parsed_r.range, Some((57, 80)));

        // Cross-shot range roundtrip
        let c_ref = format_review_ref(&tl, 150, Some((150, 162)));
        assert_eq!(
            c_ref,
            "gen09.a4.03a:150~gen09.a4.04:4 (global 150~162, takes take_01..take_02)"
        );
        let parsed_c = parse_review_ref(&c_ref, &tl).unwrap();
        assert_eq!(parsed_c.global_frame, 150);
        assert_eq!(parsed_c.range, Some((150, 162)));

        // Shorthand queries: bare global, shorthand shot:frame, shorthand range
        let j1 = parse_review_ref("200", &tl).unwrap();
        assert_eq!((j1.shot_index, j1.local_frame, j1.global_frame), (1, 42, 200));

        let j2 = parse_review_ref("A4-03a:57", &tl).unwrap();
        assert_eq!((j2.shot_index, j2.local_frame, j2.global_frame), (0, 57, 57));

        let j3 = parse_review_ref("gen09.a4.03a 57~80f", &tl).unwrap();
        assert_eq!(j3.range, Some((57, 80)));
    }
}
