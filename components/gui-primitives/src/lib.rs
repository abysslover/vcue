//! Layer-0 pure software GUI primitives for VCUE.
//!
//! Zero dependency on OS windowing (`winit`/`softbuffer`), filesystem, network, or other `vcue-*` crates.

pub mod controls;
pub mod controls_types;
pub mod i18n;
pub mod meters;
pub mod pixels;
pub mod prefs;
pub mod subtitle_paint;
pub mod text_edit_paint;
pub mod theme;
pub mod timeline_paint;

pub const FONT_PX: f32 = 14.0;

// Editorial dark studio base colors (0xAARRGGBB)
pub const BACKGROUND: u32 = 0xFF0F_1217;
pub const SURFACE: u32 = 0xFF17_1C24;
pub const SURFACE_ALT: u32 = 0xFF1F_2631;
pub const BORDER: u32 = 0xFF2C_3545;
pub const TEXT_PRIMARY: u32 = 0xFFEE_F2F7;
pub const TEXT_MUTED: u32 = 0xFF98_A4B8;
pub const ACCENT_BLUE: u32 = 0xFF3B_82F6;
pub const ACCENT_AMBER: u32 = 0xFFF5_9E0B;
pub const ACCENT_PURPLE: u32 = 0xFF8B_5CF6;
pub const STATUS_PASS: u32 = 0xFF10_B981;
pub const STATUS_LOOK: u32 = 0xFFD9_7706;
pub const STATUS_FAIL: u32 = 0xFFEF_4444;
pub const STATUS_LOCKED: u32 = 0xFF64_748B;

/// Returns true if `c` occupies two terminal/UI display columns (CJK, Hangul, full-width, emoji).
pub fn wide(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
    )
}
