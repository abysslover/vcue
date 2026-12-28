//! Low-level Markdown parsing, text normalization, duration/timecode parsing, and
//! speaker/table helpers used by `v4_plan_import` and `v4_plan_sections`.

use vcue_model::QualityTier;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SectionKind {
    Ignored,
    Characters,
    Prompts,
    Timeline,
    Dialogue,
    SceneHeading(u32),
    Other,
}

pub(crate) fn sanitize_plan_text(raw: &str) -> String {
    raw.replace('\u{00B7}', " ")
}

pub(crate) fn collapse_spaces(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(crate) fn strip_md_inline(raw: &str) -> String {
    let clean = sanitize_plan_text(raw);
    let no_bold = clean.replace("**", "").replace("__", "");
    let stripped: String = no_bold.chars().filter(|&c| c != '`').collect();
    collapse_spaces(stripped.trim_matches('*').trim())
}

pub(crate) fn slugify_ascii(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | '.' | ' ' | '/') && !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

pub(crate) fn stable_slug(raw: &str, fallback_prefix: &str, idx: usize) -> String {
    let ascii = slugify_ascii(raw);
    if !ascii.is_empty() {
        ascii
    } else {
        format!("{fallback_prefix}_{:02}", idx + 1)
    }
}

pub(crate) fn infer_voice_id(speaker: &str) -> String {
    let low = speaker.trim().to_ascii_lowercase();
    if low.contains("하나님") || low == "god" || low.contains("divine") || low.contains("yahweh")
    {
        return "voice_god".to_string();
    }
    if low.contains("내레이션")
        || low.contains("내레이터")
        || low.contains("narrator")
        || low.contains("narration")
    {
        return "voice_narrator".to_string();
    }
    if low.contains("노아") || low == "noah" {
        return "voice_noah".to_string();
    }
    if low.contains("셈") || low == "shem" {
        return "voice_shem".to_string();
    }
    if low.contains("야벳") || low == "japheth" {
        return "voice_japheth".to_string();
    }
    if low.contains("함") || low == "ham" {
        return "voice_ham".to_string();
    }
    let slug = slugify_ascii(speaker);
    if slug.is_empty() {
        "voice_speaker".to_string()
    } else {
        format!("voice_{slug}")
    }
}

pub(crate) fn classify_h2_heading(heading: &str) -> SectionKind {
    let clean = strip_md_inline(heading);
    let low = clean.to_ascii_lowercase();

    const IGNORED_KEYWORDS: &[&str] = &[
        "개정",
        "변경 요약",
        "사전 확정",
        "9대 항목",
        "원문 전문",
        "성경 원문",
        "저작권",
        "검수표",
        "검증",
        "gate ",
        "gate1",
        "checklist",
        "changelog",
        "revision",
        "scripture",
        "appendix",
        "reference text",
    ];
    if IGNORED_KEYWORDS.iter().any(|k| low.contains(k)) {
        return SectionKind::Ignored;
    }
    if low.contains("대본")
        || low.contains("발화")
        || low.contains("대사")
        || low.contains("dialogue")
        || low.contains("screenplay")
        || low.contains("script")
    {
        return SectionKind::Dialogue;
    }
    if low.contains("타임라인")
        || low.contains("컷 리스트")
        || low.contains("timeline")
        || low.contains("shot list")
        || low.contains("storyboard")
    {
        return SectionKind::Timeline;
    }
    if low.contains("등장인물")
        || low.contains("캐릭터")
        || low.contains("characters")
        || low.contains("character list")
        || low.contains("cast")
    {
        return SectionKind::Characters;
    }
    if low.contains("프롬프트")
        || low.contains("prompt")
        || low.contains("배경")
        || low.contains("visual")
    {
        return SectionKind::Prompts;
    }
    if let Some((num, _)) = parse_act_or_scene_number(&clean) {
        return SectionKind::SceneHeading(num);
    }
    SectionKind::Other
}

pub(crate) fn parse_act_or_scene_number(raw: &str) -> Option<(u32, Option<String>)> {
    let text = strip_md_inline(raw);
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();

    for kw in ["act", "scene", "shot"] {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(kw) {
            let pos = from + rel;
            let prev_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
            let after = pos + kw.len();
            let next_ok = after >= bytes.len() || !bytes[after].is_ascii_alphabetic();
            if prev_ok && next_ok {
                let mut i = after;
                while i < bytes.len()
                    && matches!(bytes[i], b' ' | b'#' | b'.' | b'-' | b'_' | b':')
                {
                    i += 1;
                }
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > start {
                    if let Ok(num) = text[start..i].parse::<u32>() {
                        let sub = if i < bytes.len()
                            && bytes[i].is_ascii_uppercase()
                            && (i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_alphanumeric())
                        {
                            Some(format!("{}{}", num, bytes[i] as char))
                        } else {
                            None
                        };
                        return Some((num, sub));
                    }
                }
            }
            from = pos + kw.len();
        }
    }

    for (idx, ch) in text.char_indices() {
        if ch == '막' && idx > 0 {
            let digits: String = text[..idx]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(num) = digits.parse::<u32>() {
                return Some((num, None));
            }
        }
    }
    None
}

fn parse_clock_secs(tok: &str) -> Option<u32> {
    let parts: Vec<&str> = tok.trim().split(':').collect();
    match parts.len() {
        2 => {
            let m = parts[0].parse::<u32>().ok()?;
            let s = parts[1].parse::<u32>().ok()?;
            (s < 60).then(|| m.saturating_mul(60).saturating_add(s))
        }
        3 => {
            let h = parts[0].parse::<u32>().ok()?;
            let m = parts[1].parse::<u32>().ok()?;
            let s = parts[2].parse::<u32>().ok()?;
            (m < 60 && s < 60).then(|| h * 3600 + m * 60 + s)
        }
        _ => None,
    }
}

pub(crate) fn parse_duration_secs(raw: &str) -> Option<u32> {
    let text = strip_md_inline(raw);

    for (idx, _) in text.match_indices('초') {
        let digits: String = text[..idx]
            .trim_end()
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(secs) = digits.parse::<u32>() {
            if secs > 0 {
                return Some(secs);
            }
        }
    }

    let tokens: Vec<&str> = text
        .split(|c: char| matches!(c, ' ' | ',' | '(' | ')' | '[' | ']' | '|' | '/' | ';'))
        .filter(|t| !t.is_empty())
        .collect();
    for (i, tok) in tokens.iter().enumerate() {
        let low = tok.to_ascii_lowercase();
        for suffix in ["seconds", "second", "secs", "sec", "s"] {
            if let Some(num_str) = low.strip_suffix(suffix) {
                if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(secs) = num_str.parse::<u32>() {
                        if secs > 0 {
                            return Some(secs);
                        }
                    }
                }
            }
        }
        if low.bytes().all(|b| b.is_ascii_digit()) && i + 1 < tokens.len() {
            let next = tokens[i + 1].to_ascii_lowercase();
            if matches!(next.as_str(), "s" | "sec" | "secs" | "second" | "seconds") {
                if let Ok(secs) = low.parse::<u32>() {
                    if secs > 0 {
                        return Some(secs);
                    }
                }
            }
        }
    }

    for sep in ['~', '–', '—', '-'] {
        for tok in &tokens {
            if let Some((a, b)) = tok.split_once(sep) {
                if let (Some(start), Some(end)) = (parse_clock_secs(a), parse_clock_secs(b)) {
                    if end > start {
                        return Some(end - start);
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn detect_shot_tier(raw: &str) -> QualityTier {
    let low = raw.to_ascii_lowercase();
    if low.contains("climax")
        || low.contains("highlight")
        || low.contains("클라이맥스")
        || low.contains("하이라이트")
    {
        return QualityTier::Highlight;
    }
    if low.contains("[draft]")
        || low.contains("(draft)")
        || low.contains("초안")
        || low
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w == "draft")
    {
        return QualityTier::Draft;
    }
    QualityTier::Standard
}

pub(crate) fn strip_trailing_timecode_paren(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.ends_with(')') {
        if let Some(open) = trimmed.rfind('(') {
            let inside = &trimmed[open + 1..trimmed.len() - 1];
            if parse_duration_secs(inside).is_some() || inside.contains(':') {
                return trimmed[..open].trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn split_md_table_row(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') || !t.contains('|') {
        return None;
    }
    let inner = t.strip_prefix('|').unwrap_or(t);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
    (!cells.is_empty()).then_some(cells)
}

fn is_table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

pub(crate) fn extract_tables(lines: &[&str]) -> Vec<(Vec<String>, Vec<Vec<String>>)> {
    let mut tables = Vec::new();
    let mut i = 0usize;
    while i + 1 < lines.len() {
        if let (Some(header), Some(sep)) = (
            split_md_table_row(lines[i]),
            split_md_table_row(lines[i + 1]),
        ) {
            if is_table_separator(&sep) {
                let mut rows = Vec::new();
                i += 2;
                while i < lines.len() {
                    if let Some(row) = split_md_table_row(lines[i]) {
                        if !is_table_separator(&row) {
                            rows.push(row);
                        }
                        i += 1;
                    } else {
                        break;
                    }
                }
                tables.push((header, rows));
                continue;
            }
        }
        i += 1;
    }
    tables
}

pub(crate) fn split_label_and_value(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("**") {
        if let Some(close) = rest.find("**") {
            let label = rest[..close].trim().trim_end_matches(':').trim();
            let after = rest[close + 2..].trim();
            if let Some(val) = after.strip_prefix(':').or_else(|| after.strip_prefix('：')) {
                return Some((label.to_string(), val.trim().to_string()));
            }
            if rest[..close].trim_end().ends_with(':') {
                return Some((label.to_string(), after.to_string()));
            }
        }
    }
    let colon_pos = trimmed.find(':').or_else(|| trimmed.find('：'))?;
    let label = trimmed[..colon_pos].trim();
    if label.is_empty()
        || label.contains("://")
        || label.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let sep_len = if trimmed[colon_pos..].starts_with('：') {
        '：'.len_utf8()
    } else {
        1
    };
    Some((label.to_string(), trimmed[colon_pos + sep_len..].trim().to_string()))
}

pub(crate) fn clean_spoken_text(raw: &str) -> String {
    let sanitized = sanitize_plan_text(raw);
    let mut s = sanitized.trim();
    if let Some(idx) = s.rfind("*(") {
        if s.ends_with(")*") {
            s = s[..idx].trim_end();
        }
    }
    for (open, close) in [('"', '"'), ('\u{201C}', '\u{201D}'), ('\u{300C}', '\u{300D}')] {
        if s.starts_with(open) && s.ends_with(close) && s.len() > open.len_utf8() + close.len_utf8()
        {
            s = &s[open.len_utf8()..s.len() - close.len_utf8()];
            break;
        }
    }
    collapse_spaces(s.trim())
}

pub(crate) fn normalize_speaker_name(raw: &str) -> String {
    let clean = strip_md_inline(raw);
    let head = clean
        .split('/')
        .next()
        .unwrap_or(&clean)
        .split('—')
        .next()
        .unwrap_or(&clean)
        .trim();
    let no_paren = head.find('(').map_or(head, |idx| head[..idx].trim());
    let low = no_paren.to_ascii_lowercase();
    if low.contains("하나님") {
        return "하나님".to_string();
    }
    if low.contains("내레이션") || low.contains("내레이터") {
        return "내레이션".to_string();
    }
    for suffix in [" 선포", " 독백", " 기도", " 대사"] {
        if let Some(stripped) = no_paren.strip_suffix(suffix) {
            if !stripped.trim().is_empty() {
                return stripped.trim().to_string();
            }
        }
    }
    no_paren.to_string()
}

pub(crate) fn clean_prompt_text(raw: &str) -> String {
    let trimmed = sanitize_plan_text(raw).trim().to_string();
    let unwrapped = if trimmed.starts_with('`') && trimmed.ends_with('`') && trimmed.len() >= 2 {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed.as_str()
    };
    collapse_spaces(&unwrapped.replace('`', ""))
}
