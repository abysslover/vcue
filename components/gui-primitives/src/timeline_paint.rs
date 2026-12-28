//! Timeline micro-segment ruler, VAD silence lip-gating waveform, and one-take splice anchors.

use crate::controls::{Action, Controls, Rect};
use crate::pixels::{color_from_argb, hline, rect, rect_border, vline};
use crate::{
    ACCENT_AMBER, ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_PASS, SURFACE_ALT, TEXT_MUTED,
    TEXT_PRIMARY,
};
use cosmic_text::{FontSystem, SwashCache};

#[derive(Clone, Debug)]
pub struct SegmentBar {
    pub index: usize,
    pub id: String,
    pub label: String,
    pub start_frame: u32,
    pub frames: u32,
    pub status_color: u32,
    pub selected: bool,
    pub has_repair: bool,
    pub must_review: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpliceAnchorKind {
    PriorClean,
    NextKeyframe,
    OverlapBand,
    Playhead,
}

#[derive(Clone, Debug)]
pub struct SpliceAnchor {
    pub frame: u32,
    pub end_frame: Option<u32>,
    pub kind: SpliceAnchorKind,
    pub label: String,
}

#[derive(Clone, Copy, Debug)]
pub struct VadSample {
    /// Normalized RMS amplitude `0.0..=1.0`.
    pub amplitude: f32,
    /// True when active speech; false when silence lip-gated to hard `0.0`.
    pub speech: bool,
    /// True during 100-150 ms cosine fade-out edge.
    pub fading: bool,
}

pub fn format_frame_tc(frame: u32, fps: u32) -> String {
    let f = fps.max(1);
    let total_sec = frame / f;
    let rem = frame % f;
    let mm = total_sec / 60;
    let ss = total_sec % 60;
    format!("{mm:02}:{ss:02}:{rem:02}")
}

/// Paint frame ruler ticks and micro-segment bars with click hit-testing.
#[allow(clippy::too_many_arguments)]
pub fn draw_timeline_ruler(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    total_frames: u32,
    fps: u32,
    segments: &[SegmentBar],
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    if w <= 8 || h <= 24 {
        return;
    }

    rect(buf, width, height, x0, y0, w, h, SURFACE_ALT);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let total = total_frames.max(1) as f32;
    let ruler_h = 22;
    hline(buf, width, height, x0, y0 + ruler_h, w, BORDER);
    controls.scrub_zone(bounds, bounds[0] + 4.0, bounds[2] - 4.0, total_frames.max(1));

    // Draw evenly spaced timecode ruler ticks
    let tick_count = (w / 96).clamp(2, 12);
    for i in 0..=tick_count {
        let frac = i as f32 / tick_count as f32;
        let tx = x0 + (frac * (w - 2) as f32) as i32;
        let frame = (frac * total).round() as u32;
        vline(buf, width, height, tx, y0 + ruler_h - 6, 6, TEXT_MUTED);
        if i < tick_count {
            let tc = format_frame_tc(frame, fps);
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                (tx + 3) as f32,
                (y0 + 3) as f32,
                x0 + w - 4,
                &tc,
                false,
                80,
                color_from_argb(TEXT_MUTED),
            );
        }
    }

    // Draw micro-segment bars below the ruler line
    let bar_y = y0 + ruler_h + 6;
    let bar_h = (h - ruler_h - 12).max(18);
    let inner_w = (w - 8) as f32;
    for seg in segments {
        let sx = x0 + 4 + ((seg.start_frame as f32 / total) * inner_w) as i32;
        let sw = (((seg.frames as f32 / total) * inner_w).round() as i32).max(16);
        let sw_clamped = sw.min(x0 + w - 4 - sx);
        if sw_clamped <= 2 {
            continue;
        }
        rect(
            buf,
            width,
            height,
            sx,
            bar_y,
            sw_clamped - 2,
            bar_h,
            seg.status_color,
        );
        if seg.selected {
            rect_border(
                buf,
                width,
                height,
                sx,
                bar_y,
                sw_clamped - 2,
                bar_h,
                2,
                0xFFFF_FFFF,
            );
        } else if seg.has_repair {
            rect_border(
                buf,
                width,
                height,
                sx,
                bar_y,
                sw_clamped - 2,
                bar_h,
                1,
                ACCENT_AMBER,
            );
        }

        let tag = if seg.must_review {
            format!("* {}", seg.label)
        } else {
            seg.label.clone()
        };
        controls.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            (sx + 5) as f32,
            (bar_y + 4) as f32,
            sx + sw_clamped - 4,
            &tag,
            true,
            85,
            color_from_argb(TEXT_PRIMARY),
        );
        let meta = format!("{}f", seg.frames);
        if bar_h >= 34 {
            controls.text_styled(
                fs,
                swash,
                buf,
                width,
                height,
                (sx + 5) as f32,
                (bar_y + 20) as f32,
                sx + sw_clamped - 4,
                &meta,
                false,
                78,
                color_from_argb(TEXT_PRIMARY),
            );
        }

        controls.target(
            [
                sx as f32,
                bar_y as f32,
                (sx + sw_clamped) as f32,
                (bar_y + bar_h) as f32,
            ],
            Action::SelectSegment(seg.index),
        );
    }
}

/// Paint VAD waveform with silence lip-gating floor (hard 0.0 non-speech vs active speech peaks).
pub fn draw_vad_waveform(
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    samples: &[VadSample],
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    if w <= 4 || h <= 8 {
        return;
    }

    rect(buf, width, height, x0, y0, w, h, 0xFF12_161E);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let mid_y = y0 + h / 2;
    hline(buf, width, height, x0 + 1, mid_y, w - 2, 0xFF23_2B3A);

    if samples.is_empty() {
        return;
    }

    let inner_w = (w - 4).max(1) as usize;
    let max_half = ((h - 6) / 2).max(2) as f32;
    for col in 0..inner_w {
        let idx = (col * samples.len()) / inner_w;
        let sample = samples[idx.min(samples.len() - 1)];
        let px = x0 + 2 + col as i32;
        if !sample.speech && !sample.fading {
            // Hard-clamped 0.0 silence lip-gate floor (slate baseline)
            rect(buf, width, height, px, mid_y - 1, 1, 2, 0xFF33_4155);
        } else {
            let amp = sample.amplitude.clamp(0.05, 1.0);
            let bar_half = (amp * max_half).round() as i32;
            let color = if sample.fading {
                ACCENT_AMBER
            } else {
                STATUS_PASS
            };
            rect(
                buf,
                width,
                height,
                px,
                mid_y - bar_half,
                1,
                (bar_half * 2).max(2),
                color,
            );
        }
    }
}

/// Paint one-take frame-anchored splice markers (`prior_clean`, `next_keyframe`, overlap band, playhead).
#[allow(clippy::too_many_arguments)]
pub fn draw_splice_anchors(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    total_frames: u32,
    anchors: &[SpliceAnchor],
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    if w <= 8 || h <= 8 {
        return;
    }

    let total = total_frames.max(1) as f32;
    let inner_w = (w - 8) as f32;
    controls.scrub_zone(bounds, bounds[0] + 4.0, bounds[2] - 4.0, total_frames.max(1));

    for anchor in anchors {
        let ax = x0 + 4 + ((anchor.frame as f32 / total) * inner_w) as i32;
        match anchor.kind {
            SpliceAnchorKind::OverlapBand => {
                let end_f = anchor.end_frame.unwrap_or(anchor.frame + 16);
                let ex = x0 + 4 + ((end_f as f32 / total) * inner_w) as i32;
                let bw = (ex - ax).max(4);
                // Translucent amber seam-fade band
                rect(buf, width, height, ax, y0 + 2, bw, h - 4, 0x44F5_9E0B);
                rect_border(buf, width, height, ax, y0 + 2, bw, h - 4, 1, ACCENT_AMBER);
            }
            SpliceAnchorKind::PriorClean => {
                vline(buf, width, height, ax, y0, h, ACCENT_BLUE);
                rect(buf, width, height, ax - 3, y0, 7, 7, ACCENT_BLUE);
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    (ax + 5) as f32,
                    (y0 + 1) as f32,
                    x0 + w - 4,
                    &anchor.label,
                    true,
                    75,
                    color_from_argb(ACCENT_BLUE),
                );
            }
            SpliceAnchorKind::NextKeyframe => {
                vline(buf, width, height, ax, y0, h, ACCENT_AMBER);
                rect(buf, width, height, ax - 3, y0 + h - 7, 7, 7, ACCENT_AMBER);
                controls.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    (ax + 5) as f32,
                    (y0 + h - 16) as f32,
                    x0 + w - 4,
                    &anchor.label,
                    true,
                    75,
                    color_from_argb(ACCENT_AMBER),
                );
            }
            SpliceAnchorKind::Playhead => {
                rect(buf, width, height, ax - 1, y0, 2, h, STATUS_FAIL);
                rect(buf, width, height, ax - 4, y0, 8, 6, STATUS_FAIL);
            }
        }
    }
}
