//! Genesis v3 / KRV / WEB canon text validation, explicit footnote stripping,
//! 3-rule `tts_text` validation, and Era 1 vocabulary + positive-prompt lint.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use vcue_model::{
    contains_middle_dot, FootnotePosition, FootnotesConfig, PronounceConfig, SayMode, StoryDoc,
    TtsChange, TtsChangeKind,
};

const ERA1_FORBID: &[&str] = &[
    "초가",
    "thatch",
    "thatched",
    "저고리",
    "유리",
    "철물",
    "기와",
    "유목 천막",
    "한복",
    "고름",
    "hanbok",
    "jeogori",
    "joseon",
    "yurt",
    "nomad tent",
];

const ERA1_ALLOW: &[&str] = &["reed-covered pit house", "reed roof"];

const KJV_ARCHAIC: &[&str] = &[
    "thee", "thou", "thy", "thine", "unto", "saith", "shalt", "hath", "doth", "remaineth", "spake",
];

const NEGATIVE_PROMPT_PREFIXES: &[&str] = &[
    "no ",
    "zero ",
    "without ",
    "never ",
    "don't ",
    "do not ",
    "avoid ",
];

const GOD_NARRATION_FORBID: &[&str] = &[
    "이르시되",
    "가라사대",
    "하셨더라",
    "하였더라",
    "복을 주시며",
    "명하셨습니다",
];

#[derive(Debug, thiserror::Error)]
pub enum TextError {
    #[error("IO error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON parse error at {path}: {source}")]
    Json {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("Book '{0}' not found")]
    BookNotFound(String),
    #[error("Chapter {book} {chapter} not found")]
    ChapterNotFound { book: String, chapter: u32 },
}

pub type TextResult<T> = Result<T, TextError>;

#[derive(Debug, Clone, Deserialize)]
pub struct BibleDoc {
    #[serde(default)]
    pub translation: String,
    pub books: Vec<BibleBook>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BibleBook {
    pub id: String,
    pub name: String,
    pub chapters: BTreeMap<String, BTreeMap<String, String>>,
}

impl BibleDoc {
    pub fn chapter_verses(&self, book_id: &str, chapter: u32) -> TextResult<BTreeMap<u32, String>> {
        let book = self
            .books
            .iter()
            .find(|b| b.id.eq_ignore_ascii_case(book_id) || b.name.eq_ignore_ascii_case(book_id))
            .ok_or_else(|| TextError::BookNotFound(book_id.to_string()))?;
        let ch = book
            .chapters
            .get(&chapter.to_string())
            .ok_or_else(|| TextError::ChapterNotFound {
                book: book_id.to_string(),
                chapter,
            })?;
        let mut out = BTreeMap::new();
        for (k, v) in ch {
            if let Ok(vn) = k.parse::<u32>() {
                out.insert(vn, v.clone());
            }
        }
        Ok(out)
    }
}

pub fn load_bible_json(path: impl AsRef<Path>) -> TextResult<BibleDoc> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path).map_err(|source| TextError::Io {
        path: path.display().to_string(),
        source,
    })?;
    serde_json::from_str(&raw).map_err(|source| TextError::Json {
        path: path.display().to_string(),
        source,
    })
}

/// Strip ONLY explicit footnotes matching `(book, chapter, verse)` in `footnotes`.
pub fn strip_verse_footnotes(
    book: &str,
    chapter: u32,
    verse: u32,
    raw: &str,
    footnotes: &FootnotesConfig,
) -> String {
    let matching: Vec<_> = footnotes
        .rules
        .iter()
        .filter(|r| r.book.eq_ignore_ascii_case(book) && r.chapter == chapter && r.verse == verse)
        .collect();
    if matching.is_empty() {
        return raw.to_string();
    }
    let mut cur = raw.to_string();
    for rule in matching {
        if !rule.marker.is_empty() {
            cur = cur.replace(&rule.marker, "");
        }
        match rule.position {
            FootnotePosition::Suffix => {
                if !rule.text.is_empty() {
                    if let Some(prefix) = cur.strip_suffix(&rule.text) {
                        cur = prefix.trim_end().to_string();
                    }
                }
            }
            FootnotePosition::Inline => {
                if !rule.text.is_empty() {
                    cur = cur.replace(&rule.text, "");
                }
            }
        }
    }
    cur
}

pub fn strip_chapter_footnotes(
    book: &str,
    chapter: u32,
    verses: &BTreeMap<u32, String>,
    footnotes: &FootnotesConfig,
) -> BTreeMap<u32, String> {
    verses
        .iter()
        .map(|(&v, t)| (v, strip_verse_footnotes(book, chapter, v, t, footnotes)))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerHit {
    pub chapter: u32,
    pub verse: u32,
    pub markers: Vec<String>,
}

/// Detect standalone numeric footnote markers like `1)`, `2)` preceded by start or whitespace.
pub fn find_footnote_markers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let preceded_ok = start == 0
                || text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace());
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if preceded_ok && i < bytes.len() && bytes[i] == b')' {
                out.push(text[start..=i].to_string());
                i += 1;
            }
        } else {
            let ch = text[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
    }
    out
}

pub fn scan_remaining_markers(
    doc: &BibleDoc,
    book: &str,
    ch_start: u32,
    ch_end: u32,
    footnotes: &FootnotesConfig,
) -> TextResult<Vec<MarkerHit>> {
    let mut hits = Vec::new();
    for ch in ch_start..=ch_end {
        for (v, raw) in doc.chapter_verses(book, ch)? {
            let clean = strip_verse_footnotes(book, ch, v, &raw, footnotes);
            let markers = find_footnote_markers(&clean);
            if !markers.is_empty() {
                hits.push(MarkerHit {
                    chapter: ch,
                    verse: v,
                    markers,
                });
            }
        }
    }
    Ok(hits)
}

/// Apply 3-rule `tts_changes` (`comma`, `spacing`, `pronounce`) to `text`.
pub fn apply_tts_changes(
    text: &str,
    changes: &[TtsChange],
    pronounce: &PronounceConfig,
) -> Result<String, String> {
    let mut cur = text.to_string();
    for (idx, ch) in changes.iter().enumerate() {
        if ch.why.trim().is_empty() {
            return Err(format!("tts_changes[{idx}] missing non-empty why"));
        }
        match ch.kind {
            TtsChangeKind::Comma => {
                if let Some(ref after) = ch.after {
                    if !cur.contains(after.as_str()) {
                        return Err(format!("tts_changes[{idx}] comma target '{after}' not found"));
                    }
                    cur = cur.replacen(after.as_str(), &format!("{after},"), 1);
                } else if let (Some(ref f), Some(ref t)) = (&ch.from, &ch.to) {
                    let fc: String = f.chars().filter(|&c| c != ',').collect();
                    let tc: String = t.chars().filter(|&c| c != ',').collect();
                    if fc != tc || !cur.contains(f.as_str()) {
                        return Err(format!("tts_changes[{idx}] invalid comma edit '{f}' -> '{t}'"));
                    }
                    cur = cur.replacen(f.as_str(), t.as_str(), 1);
                } else {
                    return Err(format!("tts_changes[{idx}] comma requires after or from/to"));
                }
            }
            TtsChangeKind::Spacing => {
                let (Some(ref f), Some(ref t)) = (&ch.from, &ch.to) else {
                    return Err(format!("tts_changes[{idx}] spacing requires from and to"));
                };
                let fc: String = f.chars().filter(|c| !c.is_whitespace()).collect();
                let tc: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                if fc != tc || !cur.contains(f.as_str()) {
                    return Err(format!("tts_changes[{idx}] spacing altered characters: '{f}' -> '{t}'"));
                }
                cur = cur.replacen(f.as_str(), t.as_str(), 1);
            }
            TtsChangeKind::Pronounce => {
                let (Some(ref f), Some(ref t)) = (&ch.from, &ch.to) else {
                    return Err(format!("tts_changes[{idx}] pronounce requires from and to"));
                };
                if !pronounce.entries.iter().any(|e| &e.from == f && &e.to == t) {
                    return Err(format!(
                        "tts_changes[{idx}] pronounce '{f}' -> '{t}' not listed in pronounce.json"
                    ));
                }
                if !cur.contains(f.as_str()) {
                    return Err(format!("tts_changes[{idx}] pronounce source '{f}' not found"));
                }
                cur = cur.replacen(f.as_str(), t.as_str(), 1);
            }
        }
    }
    Ok(cur)
}

/// Era 1 vocabulary and positive-prompt lint.
pub fn check_era1_text(text: &str, check_negative_prompt: bool) -> Vec<String> {
    let mut hits = Vec::new();
    let mut cleaned = text.to_lowercase();
    for ok in ERA1_ALLOW {
        cleaned = cleaned.replace(&ok.to_lowercase(), " ");
    }
    for bad in ERA1_FORBID {
        let low = bad.to_lowercase();
        let found = if low.is_ascii() {
            has_ascii_word(&cleaned, &low)
        } else {
            cleaned.contains(&low)
        };
        if found {
            hits.push(format!("forbidden Era 1 term '{bad}'"));
        }
    }
    if check_negative_prompt {
        for neg in NEGATIVE_PROMPT_PREFIXES {
            if has_ascii_prefix(&cleaned, neg) {
                hits.push(format!("negative phrasing '{}' in positive prompt", neg.trim()));
            }
        }
    }
    hits
}

fn has_ascii_word(haystack: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let before = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .unwrap()
                .is_ascii_alphanumeric();
        let end = abs + word.len();
        let after = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .unwrap()
                .is_ascii_alphanumeric();
        if before && after {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn has_ascii_prefix(haystack: &str, prefix: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(prefix) {
        let abs = start + pos;
        let before = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .unwrap()
                .is_ascii_alphanumeric();
        if before {
            return true;
        }
        start = abs + 1;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextFinding {
    pub rule: String,
    pub location: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextCheckReport {
    pub story_id: String,
    pub verses_checked: usize,
    pub findings: Vec<TextFinding>,
}

impl TextCheckReport {
    pub fn is_ok(&self) -> bool {
        self.findings.is_empty()
    }

    fn push(&mut self, rule: &str, location: impl Into<String>, message: impl Into<String>) {
        self.findings.push(TextFinding {
            rule: rule.to_string(),
            location: location.into(),
            message: message.into(),
        });
    }
}

fn parse_verse(v: &str) -> Option<(u32, u32)> {
    let (c, n) = v.split_once(':')?;
    Some((c.trim().parse().ok()?, n.trim().parse().ok()?))
}

/// Full Genesis v3 / KRV / WEB story check.
pub fn check_story(
    story: &StoryDoc,
    krv_doc: &BibleDoc,
    web_doc: Option<&BibleDoc>,
    footnotes: &FootnotesConfig,
    pronounce: &PronounceConfig,
) -> TextCheckReport {
    let mut rep = TextCheckReport {
        story_id: story.id.clone(),
        verses_checked: 0,
        findings: Vec::new(),
    };

    if let Ok(blob) = serde_json::to_string(story) {
        if contains_middle_dot(&blob) {
            rep.push("T001", &story.id, "contains forbidden middle dot U+00B7");
        }
    }

    let krv = match krv_doc.chapter_verses(&story.book, story.chapter) {
        Ok(raw) => strip_chapter_footnotes(&story.book, story.chapter, &raw, footnotes),
        Err(e) => {
            rep.push("T002", &story.id, format!("KRV load error: {e}"));
            return rep;
        }
    };
    rep.verses_checked = krv.len();

    let mut prev: Option<(u32, u32)> = None;
    let mut ko_by_v: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
    let mut en_by_v: BTreeMap<u32, Vec<&str>> = BTreeMap::new();

    for item in &story.reading {
        match parse_verse(&item.verse) {
            None => rep.push("T003", &item.id, format!("invalid verse '{}'", item.verse)),
            Some((ch, v)) => {
                if ch != story.chapter {
                    rep.push("T003", &item.id, format!("wrong chapter in '{}'", item.verse));
                }
                if let Some(p) = prev {
                    if (ch, v) < p {
                        rep.push("T003", &item.id, format!("verse {}:{} after {}:{}", ch, v, p.0, p.1));
                    }
                }
                prev = Some((ch, v));
                ko_by_v.entry(v).or_default().push(item.text.as_str());
                if !item.text_en.trim().is_empty() {
                    en_by_v.entry(v).or_default().push(item.text_en.trim());
                }
            }
        }

        if item.speaker == "god" {
            for bad in GOD_NARRATION_FORBID {
                if item.text.contains(bad) {
                    rep.push("T005", &item.id, format!("god voice on narration '{bad}'"));
                }
            }
        }
        if item.say == SayMode::SubtitleOnly
            && item
                .subtitle_only_because
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
        {
            rep.push("T006", &item.id, "subtitle_only requires reason");
        }
        if let Some(ref tts) = item.tts_text {
            if tts != &item.text {
                match apply_tts_changes(&item.text, &item.tts_changes, pronounce) {
                    Ok(res) if &res == tts => {}
                    Ok(res) => rep.push("T007", &item.id, format!("tts_changes gave '{res}', expected '{tts}'")),
                    Err(e) => rep.push("T007", &item.id, e),
                }
            }
        }
        let low_en = item.text_en.to_lowercase();
        for arch in KJV_ARCHAIC {
            if has_ascii_word(&low_en, arch) {
                rep.push("T004", &item.id, format!("KJV archaic word '{arch}'"));
            }
        }
    }

    for (&v, expected) in &krv {
        match ko_by_v.get(&v) {
            None => rep.push("T002", format!("{}:{}", story.chapter, v), "missing verse"),
            Some(parts) => {
                let joined = parts.join(" ");
                if joined != *expected {
                    rep.push("T002", format!("{}:{}", story.chapter, v), format!("KRV mismatch: got '{joined}'"));
                }
            }
        }
    }

    if let Some(web) = web_doc {
        if let Ok(web_v) = web.chapter_verses(&story.book, story.chapter) {
            for (&v, raw_en) in &web_v {
                let vkey = format!("{}:{}", story.chapter, v);
                let mut expected = raw_en.clone();
                for ov in &story.en_overrides {
                    if ov.verse == vkey {
                        expected = expected.replace(&ov.from, &ov.to);
                    }
                }
                if let Some(parts) = en_by_v.get(&v) {
                    let joined = parts.join(" ");
                    if joined != expected {
                        rep.push("T004", &vkey, format!("WEB mismatch: got '{joined}'"));
                    }
                }
            }
        }
    }

    for ad in &story.adapted {
        if ad.tag.trim() != "[각색]" || ad.why.trim().is_empty() {
            rep.push("T008", &ad.id, "adapted line requires '[각색]' tag and non-empty why");
        }
        for hit in check_era1_text(&format!("{} {}", ad.text, ad.text_en), false) {
            rep.push("T009", &ad.id, hit);
        }
    }
    for hit in check_era1_text(&story.title_ko, false) {
        rep.push("T009", &story.id, hit);
    }

    rep
}
