//! Pure latent cadence grid arithmetic, Audio-First timestamp mapping, and timeline ripple sync.

use vcue_model::{LatentGrid, MicroSegment, Timeline};

pub const DEFAULT_FPS: u32 = 24;
pub const DEFAULT_HEAD_TRIM: u32 = 9;
pub const MAX_H3_1344_FRAMES: u32 = 277;

/// Engine-specific splice overlap profile (belongs to the engine, never to `ProjectV4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineOverlapProfile {
    pub default_overlap_frames: u32,
    pub min_overlap: u32,
    pub max_overlap: u32,
}

impl EngineOverlapProfile {
    pub fn clamp(&self, frames: u32) -> u32 {
        frames.clamp(self.min_overlap, self.max_overlap)
    }
}

/// Returns the canonical overlap profile for a `LatentGrid` engine family.
pub fn overlap_profile_for(grid: LatentGrid) -> EngineOverlapProfile {
    match grid {
        LatentGrid::H3 => EngineOverlapProfile {
            default_overlap_frames: 22,
            min_overlap: 15,
            max_overlap: 24,
        },
        LatentGrid::Wan => EngineOverlapProfile {
            default_overlap_frames: 17,
            min_overlap: 15,
            max_overlap: 24,
        },
    }
}

/// Resolves an `EngineOverlapProfile` from a recipe/workflow engine identifier string.
pub fn overlap_profile_by_engine(engine: &str) -> EngineOverlapProfile {
    let lower = engine.trim().to_ascii_lowercase();
    if lower.contains("wan") {
        overlap_profile_for(LatentGrid::Wan)
    } else {
        overlap_profile_for(LatentGrid::H3)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentPlan {
    pub content_frames: u32,
    pub render_frames: u32,
    pub head_trim_frames: u32,
    pub exceeds_1344_cap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShiftedSegment {
    pub segment_id: String,
    pub old_start_frame: u32,
    pub new_start_frame: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RippleReport {
    pub total_frames: u32,
    pub shifted: Vec<ShiftedSegment>,
}

/// Returns true iff `frames` sits exactly on the given latent cadence.
pub fn is_valid_grid(frames: u32, grid: LatentGrid) -> bool {
    match grid {
        LatentGrid::H3 => frames >= 5 && (frames - 5) % 17 == 0,
        LatentGrid::Wan => frames >= 1 && (frames - 1) % 4 == 0,
    }
}

/// Smallest valid grid frame count `>= frames`.
pub fn snap_up(frames: u32, grid: LatentGrid) -> u32 {
    match grid {
        LatentGrid::H3 => {
            if frames <= 5 {
                5
            } else {
                let rem = (frames - 5) % 17;
                if rem == 0 {
                    frames
                } else {
                    frames.saturating_add(17 - rem)
                }
            }
        }
        LatentGrid::Wan => {
            if frames <= 1 {
                1
            } else {
                let rem = (frames - 1) % 4;
                if rem == 0 {
                    frames
                } else {
                    frames.saturating_add(4 - rem)
                }
            }
        }
    }
}

/// Nearest valid grid frame count (ties round up).
pub fn snap_nearest(frames: u32, grid: LatentGrid) -> u32 {
    let (base, step) = match grid {
        LatentGrid::H3 => (5u32, 17u32),
        LatentGrid::Wan => (1u32, 4u32),
    };
    if frames <= base {
        return base;
    }
    let up = snap_up(frames, grid);
    let down = up.saturating_sub(step).max(base);
    if up - frames <= frames - down {
        up
    } else {
        down
    }
}

/// Compute render frame count by adding head-trim margin (default 9f) and snapping up to `grid`.
pub fn render_frames_with_head_trim(content_frames: u32, head_trim: u32, grid: LatentGrid) -> u32 {
    snap_up(content_frames.saturating_add(head_trim), grid)
}

/// Ceiling conversion from milliseconds to frames at `fps` (falls back to 24 if `fps == 0`).
pub fn ms_to_frames_ceil(ms: u64, fps: u32) -> u32 {
    let fps = if fps == 0 { DEFAULT_FPS } else { fps } as u64;
    let num = ms.saturating_mul(fps);
    num.div_ceil(1000).min(u32::MAX as u64) as u32
}

/// Rounded conversion from milliseconds to frames at `fps`.
pub fn ms_to_frames_round(ms: u64, fps: u32) -> u32 {
    let fps = if fps == 0 { DEFAULT_FPS } else { fps } as u64;
    let num = ms.saturating_mul(fps).saturating_add(500);
    (num / 1000).min(u32::MAX as u64) as u32
}

/// Exact integer-rounded conversion from frames to milliseconds at `fps`.
pub fn frames_to_ms(frames: u32, fps: u32) -> u64 {
    let fps = if fps == 0 { DEFAULT_FPS } else { fps } as u64;
    ((frames as u64).saturating_mul(1000).saturating_add(fps / 2)) / fps
}

/// Audio-First segment sizing: derive content frames from audio + breaths, then compute render frames.
pub fn plan_segment_from_audio(
    audio_duration_ms: u64,
    breath_before_ms: u64,
    breath_after_ms: u64,
    fps: u32,
    head_trim: u32,
    grid: LatentGrid,
) -> SegmentPlan {
    let total_ms = audio_duration_ms
        .saturating_add(breath_before_ms)
        .saturating_add(breath_after_ms);
    let content_frames = ms_to_frames_ceil(total_ms, fps).max(1);
    let render_frames = render_frames_with_head_trim(content_frames, head_trim, grid);
    SegmentPlan {
        content_frames,
        render_frames,
        head_trim_frames: head_trim,
        exceeds_1344_cap: render_frames > MAX_H3_1344_FRAMES,
    }
}

/// Recompute contiguous `order` and `start_frame` for every micro-segment, shifting linked
/// `AudioCue` timestamps by the same frame delta as their owning segment.
pub fn ripple_sync(timeline: &mut Timeline) -> RippleReport {
    let fps = if timeline.fps == 0 {
        DEFAULT_FPS
    } else {
        timeline.fps
    };
    let mut cursor: u32 = 0;
    let mut shifted = Vec::new();

    for (idx, seg) in timeline.segments.iter_mut().enumerate() {
        seg.order = idx as u32;
        let old_start = seg.start_frame;
        if old_start != cursor {
            let delta_frames = cursor as i64 - old_start as i64;
            let delta_ms = (delta_frames * 1000) / fps as i64;
            for cue_id in &seg.audio_cue_ids {
                if let Some(cue) = timeline.audio_cues.iter_mut().find(|c| &c.id == cue_id) {
                    cue.start_ms = shift_u64(cue.start_ms, delta_ms);
                    cue.end_ms = shift_u64(cue.end_ms, delta_ms);
                }
            }
            seg.start_frame = cursor;
            shifted.push(ShiftedSegment {
                segment_id: seg.id.clone(),
                old_start_frame: old_start,
                new_start_frame: cursor,
            });
        }
        cursor = cursor.saturating_add(seg.duration_frames);
    }

    RippleReport {
        total_frames: cursor,
        shifted,
    }
}

/// Insert a new micro-segment at `index` (clamped to `len`) and ripple-sync all downstream segments.
pub fn insert_segment_ripple(
    timeline: &mut Timeline,
    index: usize,
    segment: MicroSegment,
) -> RippleReport {
    let pos = index.min(timeline.segments.len());
    timeline.segments.insert(pos, segment);
    ripple_sync(timeline)
}

/// Extend (or shrink via negative delta) a micro-segment's `duration_frames`, re-snapping its
/// `render_frames` on its latent grid and ripple-syncing all downstream segments and audio cues.
pub fn extend_segment_ripple(
    timeline: &mut Timeline,
    segment_id: &str,
    delta_frames: i32,
) -> Option<RippleReport> {
    let seg = timeline.segment_mut(segment_id)?;
    let new_dur = (seg.duration_frames as i64 + delta_frames as i64).max(1) as u32;
    seg.duration_frames = new_dur;
    seg.render_frames = render_frames_with_head_trim(new_dur, seg.head_trim_frames, seg.grid);
    Some(ripple_sync(timeline))
}

fn shift_u64(val: u64, delta: i64) -> u64 {
    if delta >= 0 {
        val.saturating_add(delta as u64)
    } else {
        val.saturating_sub(delta.unsigned_abs())
    }
}
