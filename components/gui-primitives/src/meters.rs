//! Live `memguard` <= 100 MiB RSS gauge and compute-env GPU node slot painter.

use crate::controls::{Controls, Rect};
use crate::pixels::{color_from_argb, rect, rect_border, vline};
use crate::{
    ACCENT_BLUE, BORDER, STATUS_FAIL, STATUS_LOCKED, STATUS_LOOK, STATUS_PASS, SURFACE_ALT,
    TEXT_MUTED, TEXT_PRIMARY,
};
use cosmic_text::{FontSystem, SwashCache};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemLevel {
    Ok,
    Orange,
    Red,
}

#[derive(Clone, Copy, Debug)]
pub struct MemMeterSpec {
    pub rss_mib: f64,
    pub warn_mib: f64,
    pub limit_mib: f64,
    pub level: MemLevel,
}

impl MemMeterSpec {
    pub fn from_mib(rss_mib: f64, warn_mib: f64, limit_mib: f64) -> Self {
        let level = if rss_mib >= limit_mib {
            MemLevel::Red
        } else if rss_mib >= warn_mib {
            MemLevel::Orange
        } else {
            MemLevel::Ok
        };
        Self {
            rss_mib,
            warn_mib,
            limit_mib,
            level,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GpuSlotSpec {
    pub node_id: String,
    pub gpu_label: String,
    pub role: String,
    pub allowed: bool,
    pub locked_reason: Option<String>,
    pub active_jobs: usize,
}

/// Paint a compact live `memguard <= 100 MiB` RSS meter with 80 MiB warn notch.
#[allow(clippy::too_many_arguments)]
pub fn draw_mem_meter(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    spec: MemMeterSpec,
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    if w <= 24 || h <= 16 {
        return;
    }

    rect(buf, width, height, x0, y0, w, h, SURFACE_ALT);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);

    let (bar_color, level_tag) = match spec.level {
        MemLevel::Ok => (STATUS_PASS, "OK"),
        MemLevel::Orange => (STATUS_LOOK, "WARN"),
        MemLevel::Red => (STATUS_FAIL, "LIMIT"),
    };

    let limit = spec.limit_mib.max(1.0);
    let fill_frac = (spec.rss_mib / limit).clamp(0.0, 1.0);
    let warn_frac = (spec.warn_mib / limit).clamp(0.0, 1.0);

    let bar_x = x0 + 6;
    let bar_w = (w - 12).max(8);
    let bar_y = y0 + h - 8;
    let bar_h = 5;

    rect(buf, width, height, bar_x, bar_y, bar_w, bar_h, 0xFF0E_131B);
    rect(
        buf,
        width,
        height,
        bar_x,
        bar_y,
        ((bar_w as f64 * fill_frac).round() as i32).max(2),
        bar_h,
        bar_color,
    );
    let warn_x = bar_x + (bar_w as f64 * warn_frac).round() as i32;
    vline(buf, width, height, warn_x, bar_y - 2, bar_h + 3, STATUS_LOOK);

    let text = format!(
        "RSS {:.1} / {:.0} MiB [{}]",
        spec.rss_mib, spec.limit_mib, level_tag
    );
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        (x0 + 6) as f32,
        (y0 + 3) as f32,
        x0 + w - 4,
        &text,
        true,
        82,
        color_from_argb(if spec.level == MemLevel::Ok {
            TEXT_PRIMARY
        } else {
            bar_color
        }),
    );
}

/// Paint one compute-env GPU slot card (highlighting forbidden Reserved Local LLM GPU guard).
#[allow(clippy::too_many_arguments)]
pub fn draw_gpu_slot(
    controls: &mut Controls,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    buf: &mut [u32],
    width: usize,
    height: usize,
    bounds: Rect,
    slot: &GpuSlotSpec,
) {
    let x0 = bounds[0] as i32;
    let y0 = bounds[1] as i32;
    let w = (bounds[2] - bounds[0]) as i32;
    let h = (bounds[3] - bounds[1]) as i32;
    if w <= 24 || h <= 24 {
        return;
    }

    let accent = if slot.locked_reason.is_some() {
        STATUS_FAIL
    } else if slot.allowed {
        STATUS_PASS
    } else {
        STATUS_LOCKED
    };

    rect(buf, width, height, x0, y0, w, h, SURFACE_ALT);
    rect_border(buf, width, height, x0, y0, w, h, 1, BORDER);
    rect(buf, width, height, x0, y0, 4, h, accent);

    let title = format!("{} | {}", slot.node_id, slot.gpu_label);
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        (x0 + 10) as f32,
        (y0 + 5) as f32,
        x0 + w - 8,
        &title,
        true,
        90,
        color_from_argb(TEXT_PRIMARY),
    );

    let subtitle = if let Some(ref why) = slot.locked_reason {
        format!("LOCKED: {why}")
    } else {
        format!("Role: {} | Jobs: {}", slot.role, slot.active_jobs)
    };
    controls.text_styled(
        fs,
        swash,
        buf,
        width,
        height,
        (x0 + 10) as f32,
        (y0 + 23) as f32,
        x0 + w - 8,
        &subtitle,
        false,
        82,
        color_from_argb(if slot.locked_reason.is_some() {
            STATUS_FAIL
        } else if slot.active_jobs > 0 {
            ACCENT_BLUE
        } else {
            TEXT_MUTED
        }),
    );
}
