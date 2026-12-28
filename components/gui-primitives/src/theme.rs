//! Thread-isolated dark/light theme color mapping with exact lightness-mirroring involution.

use cosmic_text::Color;
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Choice {
    #[default]
    Dark,
    Light,
    System,
}

impl Choice {
    pub fn next(self) -> Choice {
        match self {
            Choice::Dark => Choice::Light,
            Choice::Light => Choice::System,
            Choice::System => Choice::Dark,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Choice::Dark => "dark",
            Choice::Light => "light",
            Choice::System => "system",
        }
    }

    pub fn of_word(word: &str) -> Option<Choice> {
        match word {
            "dark" => Some(Choice::Dark),
            "light" => Some(Choice::Light),
            "system" => Some(Choice::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Dark,
    Light,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }
}

pub fn resolve(choice: Choice, system_dark: Option<bool>) -> Mode {
    match choice {
        Choice::Dark => Mode::Dark,
        Choice::Light => Mode::Light,
        Choice::System if system_dark == Some(false) => Mode::Light,
        Choice::System => Mode::Dark,
    }
}

/// Mirror lightness while preserving hue, chroma, and alpha (an exact involution in Light mode).
pub fn tone_with(mode: Mode, color: u32) -> u32 {
    if mode == Mode::Dark {
        return color;
    }
    let (r, g, b) = ((color >> 16) & 0xFF, (color >> 8) & 0xFF, color & 0xFF);
    let shift = 255 - (r.max(g).max(b) + r.min(g).min(b)) as i32;
    let moved = |c: u32| (c as i32 + shift) as u32;
    (color & 0xFF00_0000) | (moved(r) << 16) | (moved(g) << 8) | moved(b)
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Dark) };
}

pub fn set_mode(mode: Mode) {
    MODE.with(|m| m.set(mode));
}

pub fn mode() -> Mode {
    MODE.with(Cell::get)
}

pub struct Scope(Mode);

pub fn scoped(mode: Mode) -> Scope {
    let before = self::mode();
    set_mode(mode);
    Scope(before)
}

impl Drop for Scope {
    fn drop(&mut self) {
        set_mode(self.0);
    }
}

#[inline]
pub fn tone(color: u32) -> u32 {
    tone_with(mode(), color)
}

#[inline]
pub fn tone_ink(ink: Color) -> Color {
    let t = tone(
        0xFF00_0000 | ((ink.r() as u32) << 16) | ((ink.g() as u32) << 8) | (ink.b() as u32),
    );
    Color::rgba((t >> 16) as u8, (t >> 8) as u8, t as u8, ink.a())
}

pub fn parse_system(color_scheme: &str, gtk_theme: &str) -> Option<bool> {
    let clean = |text: &str| {
        text.trim()
            .trim_matches('\'')
            .trim_matches('"')
            .trim()
            .to_lowercase()
    };
    let (scheme, theme) = (clean(color_scheme), clean(gtk_theme));
    match scheme.as_str() {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        "default" => Some(theme.contains("dark")),
        _ if theme.is_empty() => None,
        _ => Some(theme.contains("dark")),
    }
}
