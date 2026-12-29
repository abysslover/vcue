//! Unified editable text field painting, caret/selection rendering, IME preedit insertion,
//! and `cosmic-text` pointer hit-testing for both single-line and wrapped multiline inputs.

use crate::controls::{Action, Controls, Hit, Rect, TextInputTarget};
use crate::pixels::{blit_rect_clipped, rect};
use crate::{wide, FONT_PX};
use cosmic_text::{
    Attrs, Buffer, Color, Cursor, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};

/// Cursor navigation motion for all 10 editable `TextInputTarget` fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextMoveKind {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    DocHome,
    DocEnd,
    Up,
    Down,
}

/// Interactive text-field geometry recorded during painting so mouse clicks/drags resolve to
/// exact UTF-8 byte offsets via `cosmic-text`.
#[derive(Clone, Debug)]
pub struct TextZone {
    pub rect: Rect,
    pub target: TextInputTarget,
    pub text: String,
    pub text_x: f32,
    pub text_y: f32,
    pub max_w: f32,
    pub bold: bool,
    pub size_pct: u16,
    pub multiline: bool,
    pub click_places_at_end: bool,
}

/// Rendering specification for an editable text field (single-line or wrapped multiline).
pub struct TextFieldPaint<'a> {
    pub target: TextInputTarget,
    pub box_rect: Rect,
    pub pad_x: f32,
    pub pad_y: f32,
    pub raw_text: &'a str,
    pub unfocused_override: Option<&'a str>,
    pub placeholder: &'a str,
    pub focused_prefix: Option<&'a str>,
    pub focused: bool,
    pub cursor_byte: usize,
    pub selection: Option<(usize, usize)>,
    pub ime_preedit: Option<&'a str>,
    pub bold: bool,
    pub size_pct: u16,
    pub multiline: bool,
    pub text_ink: Color,
    pub placeholder_ink: Color,
    pub caret_color: u32,
    pub selection_bg: u32,
    pub register_hit: bool,
}

/// Clamp `idx` downward to a valid UTF-8 character boundary within `s`.
pub fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Convert a global UTF-8 byte offset inside `text` to a `cosmic-text` `(line, index)` `Cursor`.
pub fn byte_offset_to_cursor(text: &str, byte_pos: usize) -> Cursor {
    let clamped = floor_char_boundary(text, byte_pos);
    let mut line_i = 0usize;
    let mut line_start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if i >= clamped {
            break;
        }
        if b == b'\n' {
            line_i += 1;
            line_start = i + 1;
        }
    }
    Cursor::new(line_i, clamped.saturating_sub(line_start))
}

/// Convert a `cosmic-text` `(line, index)` `Cursor` back to a global UTF-8 byte offset in `text`.
pub fn cursor_to_byte_offset(text: &str, cursor: Cursor) -> usize {
    let mut cur_line = 0usize;
    let mut line_start = 0usize;
    for seg in text.split('\n') {
        if cur_line == cursor.line {
            let col = floor_char_boundary(seg, cursor.index);
            return floor_char_boundary(text, line_start + col);
        }
        line_start += seg.len() + 1;
        cur_line += 1;
    }
    text.len()
}

pub(crate) fn shape_edit_buffer(
    fs: &mut FontSystem,
    text: &str,
    bold: bool,
    size_pct: u16,
    scale: f32,
    font_px: f32,
    max_w: f32,
    multiline: bool,
) -> (Buffer, f32) {
    let fp = if font_px <= 0.0 { FONT_PX } else { font_px };
    let sc = (if scale <= 0.0 { 1.0 } else { scale }) * (size_pct as f32 / 100.0);
    let lh = (fp + 4.0) * sc;
    let mut b = Buffer::new(fs, Metrics::new(fp * sc, lh));
    if multiline {
        b.set_wrap(Wrap::WordOrGlyph);
        b.set_size(Some(max_w.max(24.0)), None);
    } else {
        b.set_wrap(Wrap::None);
        b.set_size(Some(100_000.0), Some(lh * 1.4));
    }
    let attrs = Attrs::new()
        .family(Family::SansSerif)
        .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
    b.set_text(text, &attrs, Shaping::Advanced, None);
    b.shape_until_scroll(fs, false);
    (b, lh)
}

impl Controls {
    /// Render an editable single-line or multiline text field with exact caret positioning,
    /// selection highlight rectangles, mid-string IME preedit rendering, auto-scroll, and
    /// `TextZone` registration for mouse-click / drag cursor placement.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_editable_text(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        spec: TextFieldPaint<'_>,
    ) {
        let inner_x0 = spec.box_rect[0] + spec.pad_x;
        let inner_y0 = spec.box_rect[1] + spec.pad_y;
        let inner_x1 = (spec.box_rect[2] - spec.pad_x).max(inner_x0 + 8.0);
        let inner_y1 = (spec.box_rect[3] - 2.0).max(inner_y0 + 10.0);

        let mut edit_x0 = inner_x0;
        if spec.focused {
            if let Some(pfx) = spec.focused_prefix.filter(|s| !s.is_empty()) {
                let pw = self.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    inner_x0,
                    inner_y0,
                    inner_x1 as i32,
                    pfx,
                    spec.bold,
                    spec.size_pct,
                    spec.text_ink,
                );
                edit_x0 = (inner_x0 + pw).min(inner_x1 - 12.0);
            }
        }
        let avail_w = (inner_x1 - edit_x0).max(16.0);
        let avail_h = (inner_y1 - inner_y0).max(12.0);

        if !spec.focused {
            let (shown, ink, click_end) = if let Some(custom) = spec.unfocused_override {
                (custom, spec.text_ink, true)
            } else if spec.raw_text.is_empty() {
                (spec.placeholder, spec.placeholder_ink, true)
            } else {
                (spec.raw_text, spec.text_ink, false)
            };
            if spec.multiline {
                self.text_wrapped(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    edit_x0,
                    inner_y0,
                    avail_w,
                    inner_y1,
                    shown,
                    spec.bold,
                    spec.size_pct,
                    ink,
                );
            } else {
                self.text_styled(
                    fs,
                    swash,
                    buf,
                    width,
                    height,
                    edit_x0,
                    inner_y0,
                    inner_x1 as i32,
                    shown,
                    spec.bold,
                    spec.size_pct,
                    ink,
                );
            }
            if spec.register_hit {
                self.hits.push(Hit {
                    rect: spec.box_rect,
                    action: Action::FocusTextInput(spec.target),
                });
                self.text_zones.push(TextZone {
                    rect: spec.box_rect,
                    target: spec.target,
                    text: spec.raw_text.to_string(),
                    text_x: edit_x0,
                    text_y: inner_y0,
                    max_w: avail_w,
                    bold: spec.bold,
                    size_pct: spec.size_pct,
                    multiline: spec.multiline,
                    click_places_at_end: click_end,
                });
            }
            return;
        }

        let cur = floor_char_boundary(spec.raw_text, spec.cursor_byte);
        let sel = spec.selection.and_then(|(a, b)| {
            let lo = floor_char_boundary(spec.raw_text, a.min(b));
            let hi = floor_char_boundary(spec.raw_text, a.max(b));
            (lo < hi).then_some((lo, hi))
        });

        let (display_text, caret_byte, draw_sel) =
            if let Some(pre) = spec.ime_preedit.filter(|s| !s.is_empty()) {
                let (before_end, after_start) = sel.unwrap_or((cur, cur));
                let disp = format!(
                    "{}[{}]{}",
                    &spec.raw_text[..before_end],
                    pre,
                    &spec.raw_text[after_start..]
                );
                (disp, before_end + 1 + pre.len() + 1, None)
            } else {
                (spec.raw_text.to_string(), cur, sel)
            };

        let (mut buffer, line_h) = shape_edit_buffer(
            fs,
            &display_text,
            spec.bold,
            spec.size_pct,
            self.scale,
            self.font_px,
            avail_w,
            spec.multiline,
        );
        self.shapes += 1;

        let caret_cursor = byte_offset_to_cursor(&display_text, caret_byte);
        let (caret_x, caret_y) = buffer.cursor_position(&caret_cursor).unwrap_or((0.0, 0.0));

        let scroll_x = if !spec.multiline && caret_x > avail_w - 6.0 {
            (caret_x - (avail_w - 10.0)).max(0.0)
        } else {
            0.0
        };
        let scroll_y = if spec.multiline && caret_y + line_h > avail_h {
            (caret_y + line_h - avail_h).max(0.0)
        } else {
            0.0
        };

        let clip_x0 = edit_x0.floor() as i32;
        let clip_y0 = inner_y0.floor() as i32;
        let clip_x1 = inner_x1.ceil() as i32;
        let clip_y1 = inner_y1.ceil() as i32;

        if let Some((lo, hi)) = draw_sel {
            let start_c = byte_offset_to_cursor(&display_text, lo);
            let end_c = byte_offset_to_cursor(&display_text, hi);
            for run in buffer.layout_runs() {
                for (hx, hw) in run.highlight(start_c, end_c) {
                    let sx0 = ((edit_x0 + hx - scroll_x).floor() as i32).max(clip_x0);
                    let sx1 = ((edit_x0 + hx + hw - scroll_x).ceil() as i32).min(clip_x1);
                    let sy0 = ((inner_y0 + run.line_top - scroll_y).floor() as i32).max(clip_y0);
                    let sy1 = ((inner_y0 + run.line_top + run.line_height - scroll_y).ceil() as i32)
                        .min(clip_y1);
                    if sx1 > sx0 && sy1 > sy0 {
                        rect(
                            buf,
                            width,
                            height,
                            sx0,
                            sy0,
                            sx1 - sx0,
                            sy1 - sy0,
                            spec.selection_bg,
                        );
                    }
                }
            }
        }

        blit_rect_clipped(
            &mut buffer,
            fs,
            swash,
            buf,
            width,
            height,
            (edit_x0 - scroll_x).round() as i32,
            (inner_y0 - scroll_y).round() as i32,
            clip_x0,
            clip_y0,
            clip_x1,
            clip_y1,
            spec.text_ink,
        );

        let cx = ((edit_x0 + caret_x - scroll_x).round() as i32).clamp(clip_x0, (clip_x1 - 2).max(clip_x0));
        let cy0 = ((inner_y0 + caret_y - scroll_y).round() as i32).max(clip_y0);
        let cy1 = ((inner_y0 + caret_y + (line_h - 2.0).max(10.0) - scroll_y).round() as i32)
            .min(clip_y1);
        if cy1 > cy0 {
            rect(buf, width, height, cx, cy0, 2, cy1 - cy0, spec.caret_color);
        }

        if spec.register_hit {
            self.hits.push(Hit {
                rect: spec.box_rect,
                action: Action::FocusTextInput(spec.target),
            });
            self.text_zones.push(TextZone {
                rect: spec.box_rect,
                target: spec.target,
                text: spec.raw_text.to_string(),
                text_x: edit_x0 - scroll_x,
                text_y: inner_y0 - scroll_y,
                max_w: avail_w,
                bold: spec.bold,
                size_pct: spec.size_pct,
                multiline: spec.multiline,
                click_places_at_end: false,
            });
        }
    }

    /// Upgrade a `FocusTextInput(target)` hit at `(x, y)` into `FocusTextInputAt(target, byte, shift)`
    /// by hit-testing the matching topmost `TextZone` with `cosmic-text`.
    pub fn resolve_text_click(
        &mut self,
        fs: &mut FontSystem,
        target: TextInputTarget,
        x: f32,
        y: f32,
        extend: bool,
    ) -> Action {
        let Some(zone) = self
            .text_zones
            .iter()
            .rev()
            .find(|z| {
                z.target == target
                    && x >= z.rect[0]
                    && x < z.rect[2]
                    && y >= z.rect[1]
                    && y < z.rect[3]
            })
            .cloned()
        else {
            return Action::FocusTextInput(target);
        };
        if zone.click_places_at_end || zone.text.is_empty() {
            return Action::FocusTextInputAt(target, zone.text.len(), extend);
        }
        let offset = self.hit_test_zone_offset(fs, &zone, x, y);
        Action::FocusTextInputAt(target, offset, extend)
    }

    /// Resolve a pointer drag at `(x, y)` inside/across a text input box into a selection-extending
    /// `FocusTextInputAt(target, byte, true)`.
    pub fn resolve_text_drag(
        &mut self,
        fs: &mut FontSystem,
        target: TextInputTarget,
        x: f32,
        y: f32,
    ) -> Option<Action> {
        let zone = self
            .text_zones
            .iter()
            .rev()
            .find(|z| z.target == target && y >= z.rect[1] && y < z.rect[3])
            .or_else(|| self.text_zones.iter().rev().find(|z| z.target == target))
            .cloned()?;
        if zone.text.is_empty() {
            return Some(Action::FocusTextInputAt(target, 0, true));
        }
        let offset = self.hit_test_zone_offset(fs, &zone, x, y);
        Some(Action::FocusTextInputAt(target, offset, true))
    }

    fn hit_test_zone_offset(
        &mut self,
        fs: &mut FontSystem,
        zone: &TextZone,
        x: f32,
        y: f32,
    ) -> usize {
        let (buffer, line_h) = shape_edit_buffer(
            fs,
            &zone.text,
            zone.bold,
            zone.size_pct,
            self.scale,
            self.font_px,
            zone.max_w,
            zone.multiline,
        );
        self.shapes += 1;
        let local_x = x - zone.text_x;
        let local_y = if zone.multiline {
            (y - zone.text_y).max(0.0)
        } else {
            line_h * 0.5
        };
        match buffer.hit(local_x, local_y) {
            Some(cursor) => cursor_to_byte_offset(&zone.text, cursor),
            None if local_x <= 0.0 => 0,
            None => zone.text.len(),
        }
    }
}

/// Wrap `text` into display lines of at most `max_cols` columns (2 for wide CJK/Hangul, 1 for ASCII).
pub fn wrap_cols(text: &str, max_cols: usize) -> Vec<String> {
    let cap = max_cols.max(8);
    let col_w = |c: char| if wide(c) { 2 } else { 1 };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_cols = 0usize;
    let mut last_space: Option<usize> = None;

    for ch in text.chars() {
        let w = col_w(ch);
        if cur_cols + w > cap && !cur.is_empty() {
            if ch == ' ' {
                out.push(std::mem::take(&mut cur));
                cur_cols = 0;
                last_space = None;
                continue;
            }
            if let Some(sp) = last_space.take() {
                let tail = cur[sp + 1..].to_string();
                cur.truncate(sp);
                out.push(std::mem::take(&mut cur));
                cur_cols = tail.chars().map(col_w).sum();
                cur = tail;
            } else {
                out.push(std::mem::take(&mut cur));
                cur_cols = 0;
            }
        }
        if ch == ' ' && !cur.is_empty() {
            last_space = Some(cur.len());
        }
        cur.push(ch);
        cur_cols += w;
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur);
    }
    out
}
