//! English-first, Lico-style pluggable JSON language pack engine.
//!
//! Zero external crate dependencies: parses flat `{ "key": "value" }` JSON objects in pure Rust.
//! Built-in `"en"` (default) and `"ko"` packs are embedded at compile time; external `*.json`
//! packs are dynamically discovered from `$VCUE_CONFIG_DIR/locales/` (or `~/.config/vcue/locales/`)
//! and any caller-supplied directories such as `<workspace_dir>/locales/`.

use crate::prefs::config_dir;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const DEFAULT_LANG: &str = "en";
pub const BUILTIN_EN_JSON: &str = include_str!("../../../locales/en.json");
pub const BUILTIN_KO_JSON: &str = include_str!("../../../locales/ko.json");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangPack {
    pub code: String,
    pub label: String,
    entries: BTreeMap<String, String>,
}

impl LangPack {
    /// Parse a flat JSON string-map `{ "key": "translated text" }` into a [`LangPack`].
    ///
    /// Special key `"_label"` sets the display label (e.g., `"EN"`, `"한국어"`); if omitted,
    /// the uppercase language code is used. Metadata keys beginning with `_` are excluded from
    /// lookup entries.
    pub fn parse_json(code: &str, raw: &str) -> Result<Self, String> {
        let norm_code = normalize_code(code);
        if norm_code.is_empty() {
            return Err("language code cannot be empty".to_string());
        }
        let map = parse_flat_json_object(raw)?;
        let mut label = norm_code.to_uppercase();
        let mut entries = BTreeMap::new();
        for (k, v) in map {
            if k == "_label" {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    label = trimmed.to_string();
                }
            } else if !k.starts_with('_') {
                entries.insert(k, v);
            }
        }
        Ok(Self {
            code: norm_code,
            label,
            entries,
        })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn merge_from(&mut self, other: LangPack) {
        if !other.label.is_empty() {
            self.label = other.label;
        }
        for (k, v) in other.entries {
            self.entries.insert(k, v);
        }
    }
}

#[derive(Clone, Debug)]
pub struct I18n {
    packs: BTreeMap<String, LangPack>,
    active: String,
}

impl Default for I18n {
    fn default() -> Self {
        Self::new(DEFAULT_LANG, &[])
    }
}

impl I18n {
    /// Create an English-first i18n catalog with built-in `en` and `ko` packs plus external
    /// `*.json` packs discovered from `$VCUE_CONFIG_DIR/locales` (or `~/.config/vcue/locales`)
    /// and `extra_dirs` (each scanned both directly and under `<dir>/locales` if present).
    pub fn new(initial_lang: &str, extra_dirs: &[&Path]) -> Self {
        let mut packs = BTreeMap::new();

        if let Ok(en) = LangPack::parse_json("en", BUILTIN_EN_JSON) {
            packs.insert(en.code.clone(), en);
        }
        if let Ok(ko) = LangPack::parse_json("ko", BUILTIN_KO_JSON) {
            packs.insert(ko.code.clone(), ko);
        }

        let mut catalog = Self {
            packs,
            active: DEFAULT_LANG.to_string(),
        };

        if let Some(cfg) = config_dir() {
            let user_locales = cfg.join("locales");
            catalog.load_pack_dir(&user_locales);
        }

        for dir in extra_dirs {
            catalog.load_pack_dir(dir);
            let nested = dir.join("locales");
            if nested.is_dir() && nested != *dir {
                catalog.load_pack_dir(&nested);
            }
        }

        let _ = catalog.set_language(initial_lang);
        catalog
    }

    /// Scan `dir` for `*.json` language packs and load or merge them into the catalog.
    /// Invalid files or unreadable directories are silently skipped (never panics).
    pub fn load_pack_dir(&mut self, dir: &Path) -> usize {
        let Ok(rd) = fs::read_dir(dir) else {
            return 0;
        };
        let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();

        let mut loaded = 0usize;
        for path in paths {
            if !path.is_file() {
                continue;
            }
            let is_json = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("json"))
                .unwrap_or(false);
            if !is_json {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let code = normalize_code(stem);
            if code.is_empty() {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(pack) = LangPack::parse_json(&code, &raw) else {
                continue;
            };
            match self.packs.get_mut(&code) {
                Some(existing) => existing.merge_from(pack),
                None => {
                    self.packs.insert(code, pack);
                }
            }
            loaded += 1;
        }
        loaded
    }

    pub fn active_code(&self) -> &str {
        &self.active
    }

    pub fn active_label(&self) -> &str {
        self.packs
            .get(&self.active)
            .map(|p| p.label.as_str())
            .unwrap_or("EN")
    }

    /// Deterministic list of available language codes: `"en"` first, `"ko"` second (if present),
    /// followed by any additional discovered language codes in alphabetical order.
    pub fn available_codes(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.packs.len());
        if self.packs.contains_key("en") {
            out.push("en".to_string());
        }
        if self.packs.contains_key("ko") {
            out.push("ko".to_string());
        }
        for code in self.packs.keys() {
            if code != "en" && code != "ko" {
                out.push(code.clone());
            }
        }
        out
    }

    pub fn set_language(&mut self, code: &str) -> bool {
        let norm = normalize_code(code);
        if self.packs.contains_key(&norm) {
            self.active = norm;
            true
        } else {
            false
        }
    }

    pub fn cycle_language(&mut self) -> String {
        let codes = self.available_codes();
        if codes.is_empty() {
            return self.active.clone();
        }
        let pos = codes
            .iter()
            .position(|c| c == &self.active)
            .unwrap_or(0);
        let next = &codes[(pos + 1) % codes.len()];
        self.active = next.clone();
        self.active.clone()
    }

    /// Translate `key` using active language -> English (`en`) fallback -> `key`.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.lookup_active_or_en(key).unwrap_or(key)
    }

    /// Alias for [`I18n::t`].
    pub fn tr<'a>(&'a self, key: &'a str) -> &'a str {
        self.t(key)
    }

    /// Translate `key` using active language -> English (`en`) fallback -> explicit `fallback`.
    pub fn tr_or<'a>(&'a self, key: &'a str, fallback: &'a str) -> &'a str {
        self.lookup_active_or_en(key).unwrap_or(fallback)
    }

    /// Translate `key` and interpolate `{name}` placeholders in a single pass.
    pub fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let template = self.t(key);
        interpolate(template, vars)
    }

    pub fn pack(&self, code: &str) -> Option<&LangPack> {
        self.packs.get(&normalize_code(code))
    }

    fn lookup_active_or_en(&self, key: &str) -> Option<&str> {
        if let Some(pack) = self.packs.get(&self.active) {
            if let Some(val) = pack.get(key) {
                return Some(val);
            }
        }
        if self.active != DEFAULT_LANG {
            if let Some(en) = self.packs.get(DEFAULT_LANG) {
                if let Some(val) = en.get(key) {
                    return Some(val);
                }
            }
        }
        None
    }
}

fn normalize_code(code: &str) -> String {
    code.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn interpolate(template: &str, vars: &[(&str, &str)]) -> String {
    if vars.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len() + 16);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(rel_end) = template[i + 1..].find('}') {
                let end = i + 1 + rel_end;
                let name = &template[i + 1..end];
                if let Some((_, val)) = vars.iter().find(|(k, _)| *k == name) {
                    out.push_str(val);
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Pure-Rust zero-dependency parser for flat JSON objects `{ "key": "value", ... }`.
pub(crate) fn parse_flat_json_object(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut parser = JsonCursor::new(raw);
    parser.skip_ws();
    parser.expect_byte(b'{')?;
    let mut map = BTreeMap::new();
    parser.skip_ws();
    if parser.peek() == Some(b'}') {
        parser.pos += 1;
        parser.skip_ws();
        if !parser.is_eof() {
            return Err("trailing characters after JSON object".to_string());
        }
        return Ok(map);
    }
    loop {
        parser.skip_ws();
        let key = parser.parse_string()?;
        parser.skip_ws();
        parser.expect_byte(b':')?;
        parser.skip_ws();
        let val = parser.parse_string()?;
        map.insert(key, val);
        parser.skip_ws();
        match parser.peek() {
            Some(b',') => {
                parser.pos += 1;
                parser.skip_ws();
                // Allow trailing comma cleanly if encountered, otherwise parse next pair
                if parser.peek() == Some(b'}') {
                    parser.pos += 1;
                    break;
                }
            }
            Some(b'}') => {
                parser.pos += 1;
                break;
            }
            other => {
                return Err(format!(
                    "expected ',' or '}}' at byte {}, found {:?}",
                    parser.pos, other
                ));
            }
        }
    }
    parser.skip_ws();
    if !parser.is_eof() {
        return Err(format!("trailing content at byte {}", parser.pos));
    }
    Ok(map)
}

pub(crate) struct JsonCursor<'a> {
    pub(crate) src: &'a str,
    pub(crate) bytes: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> JsonCursor<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        let stripped = src.strip_prefix('\u{FEFF}').unwrap_or(src);
        Self {
            src: stripped,
            bytes: stripped.as_bytes(),
            pos: 0,
        }
    }

    pub(crate) fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    pub(crate) fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    pub(crate) fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            other => Err(format!(
                "expected '{}' at byte {}, found {:?}",
                expected as char, self.pos, other
            )),
        }
    }

    pub(crate) fn parse_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while !self.is_eof() {
            let b = self.bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self
                        .peek()
                        .ok_or_else(|| "unterminated string escape".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // UTF-16 surrogate pair
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired high surrogate in \\u escape".to_string());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in \\u escape".to_string());
                                }
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                let ch = char::from_u32(cp)
                                    .ok_or_else(|| "invalid unicode scalar".to_string())?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(code as u32)
                                    .ok_or_else(|| "invalid \\u code point".to_string())?;
                                out.push(ch);
                            }
                        }
                        other => {
                            return Err(format!("invalid escape '\\{}'", other as char));
                        }
                    }
                }
                0x00..=0x1F => {
                    return Err(format!(
                        "unescaped control character 0x{b:02X} in string"
                    ));
                }
                _ => {
                    let ch = self.src[self.pos..].chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\uXXXX escape".to_string());
        }
        let slice = &self.src[self.pos..self.pos + 4];
        let val = u16::from_str_radix(slice, 16)
            .map_err(|_| format!("invalid hex escape '{slice}'"))?;
        self.pos += 4;
        Ok(val)
    }

    pub(crate) fn skip_value(&mut self) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err("malformed JSON array".to_string()),
                    }
                }
            }
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.expect_byte(b':')?;
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err("malformed JSON object".to_string()),
                    }
                }
            }
            Some(_) => {
                while let Some(b) = self.peek() {
                    if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                        break;
                    }
                    self.pos += 1;
                }
                Ok(())
            }
            None => Err("unexpected EOF in JSON value".to_string()),
        }
    }
}

pub(crate) fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}
