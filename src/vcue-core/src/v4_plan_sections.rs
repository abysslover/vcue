//! Section-level extractors for structured Markdown chapter plans:
//! characters table, visual prompts, ACT timeline table, headings, and dialogue blocks.

use crate::v4_blocking_starter::build_starter_set_elements;
use crate::v4_plan_import::{ParsedCharacter, ParsedLine, ParsedShot};
use crate::v4_plan_text::{
    classify_h2_heading, clean_prompt_text, clean_spoken_text, detect_shot_tier, extract_tables,
    infer_voice_id, normalize_speaker_name, parse_act_or_scene_number, parse_duration_secs,
    slugify_ascii, split_label_and_value, stable_slug, strip_md_inline,
    strip_trailing_timecode_paren, SectionKind,
};
use std::collections::{BTreeMap, BTreeSet};
use vcue_model::SpatialSet;

pub(crate) const DEFAULT_SHOT_SECS: u32 = 15;

pub(crate) struct MdSection<'a> {
    pub heading: Option<String>,
    pub kind: SectionKind,
    pub lines: Vec<&'a str>,
}

pub(crate) fn split_sections(md_text: &str) -> (Option<String>, Vec<MdSection<'_>>) {
    let mut title: Option<String> = None;
    let mut sections: Vec<MdSection<'_>> = Vec::new();
    let mut current = MdSection {
        heading: None,
        kind: SectionKind::Other,
        lines: Vec::new(),
    };
    let mut in_fence = false;

    for line in md_text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            current.lines.push(line);
            continue;
        }
        if !in_fence {
            if let Some(h1) = trimmed.strip_prefix("# ") {
                if title.is_none() {
                    let clean = strip_md_inline(h1);
                    if !clean.is_empty() {
                        title = Some(clean);
                    }
                }
                continue;
            }
            if let Some(h2) = trimmed.strip_prefix("## ") {
                if current.heading.is_some() || !current.lines.is_empty() {
                    sections.push(current);
                }
                current = MdSection {
                    heading: Some(strip_md_inline(h2)),
                    kind: classify_h2_heading(h2),
                    lines: Vec::new(),
                };
                continue;
            }
        }
        current.lines.push(line);
    }
    if current.heading.is_some() || !current.lines.is_empty() {
        sections.push(current);
    }
    (title, sections)
}

fn is_non_visual_character_row(name_clean: &str, joined_row: &str) -> bool {
    let low_name = name_clean.to_ascii_lowercase();
    let low_all = joined_row.to_ascii_lowercase();
    const NON_VISUAL: &[&str] = &[
        "하나님 음성",
        "하나님 직접 음성",
        "내레이션",
        "내레이터",
        "narrator",
        "narration",
        "aniconic",
        "비시각화",
        "voice-only",
        "voice only",
        "음성 전용",
        "divine voice",
        "god voice",
        "ref #div",
        "ref #nar",
    ];
    NON_VISUAL
        .iter()
        .any(|m| low_name.contains(m) || low_all.contains(m))
}

fn extract_canonical_char_id(cell: &str) -> Option<String> {
    let clean = strip_md_inline(cell);
    clean
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|tok| tok.starts_with("chr_") && tok.len() > 4)
        .map(|tok| tok.to_ascii_lowercase())
}

fn extract_ssot_slug(cell: &str) -> Option<String> {
    let clean = strip_md_inline(cell);
    let first = clean
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|t| !t.is_empty())?;
    (first.len() >= 2 && first.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then(|| first.to_ascii_lowercase())
}

fn clean_character_display_name(raw: &str) -> String {
    let stripped = strip_md_inline(raw);
    let base = stripped
        .find('(')
        .map_or(stripped.as_str(), |idx| stripped[..idx].trim());
    if base.is_empty() {
        stripped
    } else {
        base.to_string()
    }
}

pub(crate) fn parse_characters_from_section(lines: &[&str]) -> Vec<ParsedCharacter> {
    let mut out = Vec::new();
    let mut seen_slugs = BTreeSet::new();

    for (header, rows) in extract_tables(lines) {
        let headers_low: Vec<String> = header
            .iter()
            .map(|h| strip_md_inline(h).to_ascii_lowercase())
            .collect();
        let name_col = headers_low
            .iter()
            .position(|h| {
                h.contains("캐릭터")
                    || h.contains("인물")
                    || h.contains("이름")
                    || h.contains("character")
                    || h.contains("name")
            })
            .unwrap_or(0);
        let id_col = headers_low
            .iter()
            .position(|h| h.contains("정본") || h.contains("id") || h.contains("ref"));
        let ssot_col = headers_low
            .iter()
            .position(|h| h.contains("ssot") || h.contains("마스터"));
        let age_col = headers_low
            .iter()
            .position(|h| h.contains("연령") || h.contains("나이") || h.contains("age"));
        let outfit_col = headers_low.iter().position(|h| {
            h.contains("복식")
                || h.contains("의상")
                || h.contains("복장")
                || h.contains("wardrobe")
                || h.contains("outfit")
                || h.contains("costume")
                || h.contains("description")
                || h.contains("notes")
        });
        let voice_col = headers_low
            .iter()
            .position(|h| h.contains("음성") || h.contains("voice"));

        for row in rows {
            let Some(raw_name) = row.get(name_col) else {
                continue;
            };
            let display_name = clean_character_display_name(raw_name);
            if display_name.is_empty() || matches!(display_name.as_str(), "-" | "—") {
                continue;
            }
            if is_non_visual_character_row(&display_name, &row.join(" ")) {
                continue;
            }

            let canonical_id = id_col
                .and_then(|c| row.get(c))
                .and_then(|v| extract_canonical_char_id(v))
                .or_else(|| row.iter().find_map(|cell| extract_canonical_char_id(cell)));
            let ssot_slug = ssot_col
                .and_then(|c| row.get(c))
                .and_then(|v| extract_ssot_slug(v));

            let base_slug = if let Some(ref cid) = canonical_id {
                slugify_ascii(cid.rsplit('_').next().unwrap_or(cid))
            } else if let Some(ref ss) = ssot_slug {
                slugify_ascii(ss)
            } else {
                stable_slug(&display_name, "char", out.len())
            };
            let base = if base_slug.is_empty() {
                format!("char_{:02}", out.len() + 1)
            } else {
                base_slug
            };
            let mut slug = base.clone();
            let mut n = 2usize;
            while !seen_slugs.insert(slug.clone()) {
                slug = format!("{base}_{n}");
                n += 1;
            }

            let cell_clean = |col: Option<usize>| -> String {
                col.and_then(|c| row.get(c))
                    .map(|v| strip_md_inline(v))
                    .filter(|v| !v.is_empty() && !matches!(v.as_str(), "-" | "—"))
                    .unwrap_or_default()
            };
            let age_raw = cell_clean(age_col);
            out.push(ParsedCharacter {
                slug,
                canonical_id,
                display_name,
                age: if age_raw.is_empty() {
                    "adult".to_string()
                } else {
                    age_raw
                },
                outfit: cell_clean(outfit_col),
                voice_note: cell_clean(voice_col),
            });
        }
    }
    out
}

pub(crate) fn parse_prompts_from_lines(
    lines: &[&str],
    out: &mut BTreeMap<u32, Vec<(Option<String>, String)>>,
) {
    let mut i = 0usize;
    let mut in_fence = false;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if !in_fence {
            if let Some(body) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
            {
                if let Some((head, tail)) = split_label_and_value(body) {
                    if let Some((act_num, sub_tag)) = parse_act_or_scene_number(&head) {
                        let mut prompt = clean_prompt_text(&tail);
                        if prompt.is_empty() && i + 1 < lines.len() {
                            let next_trim = lines[i + 1].trim();
                            if !next_trim.is_empty()
                                && !next_trim.starts_with('#')
                                && !next_trim.starts_with("- ")
                                && !next_trim.starts_with("* ")
                                && !next_trim.starts_with('|')
                            {
                                prompt = clean_prompt_text(next_trim);
                                i += 1;
                            }
                        }
                        if !prompt.is_empty() {
                            out.entry(act_num).or_default().push((sub_tag, prompt));
                        }
                    }
                }
            }
        }
        i += 1;
    }
}

fn format_merged_prompt(entries: &[(Option<String>, String)]) -> Option<String> {
    match entries.len() {
        0 => None,
        1 => Some(entries[0].1.clone()),
        _ => Some(
            entries
                .iter()
                .map(|(sub, text)| match sub {
                    Some(tag) => format!("[ACT {tag}] {text}"),
                    None => text.clone(),
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

pub(crate) fn parse_shots_from_timeline_table(
    lines: &[&str],
    fps: u32,
    prompts_by_act: &BTreeMap<u32, Vec<(Option<String>, String)>>,
) -> Vec<ParsedShot> {
    let mut shots = Vec::new();
    for (header, rows) in extract_tables(lines) {
        let headers_low: Vec<String> = header
            .iter()
            .map(|h| strip_md_inline(h).to_ascii_lowercase())
            .collect();
        let looks_like_timeline = headers_low.iter().any(|h| {
            h.contains("act")
                || h.contains("타임라인")
                || h.contains("씬")
                || h.contains("scene")
                || h.contains("shot")
                || h.contains("컷")
        });
        if !looks_like_timeline {
            continue;
        }
        let dir_col = headers_low.iter().position(|h| {
            h.contains("씬 구성")
                || h.contains("연출")
                || h.contains("내용")
                || h.contains("direction")
                || h.contains("visual")
                || h.contains("description")
                || h.contains("action")
        });
        let dur_col = headers_low
            .iter()
            .position(|h| h.contains("duration") || h.contains("길이") || h.contains("시간"));

        for row in rows {
            let Some(col0) = row.first() else {
                continue;
            };
            let act_number = parse_act_or_scene_number(col0).map(|(n, _)| n);
            let title_raw = strip_md_inline(col0);
            let title = strip_trailing_timecode_paren(&title_raw);
            if title.is_empty() {
                continue;
            }
            let duration_secs = parse_duration_secs(col0)
                .or_else(|| {
                    dur_col
                        .and_then(|c| row.get(c))
                        .and_then(|v| parse_duration_secs(v))
                })
                .unwrap_or(DEFAULT_SHOT_SECS)
                .max(1);
            let scene_dir = dir_col
                .and_then(|c| row.get(c))
                .map(|v| strip_md_inline(v))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    row.iter()
                        .skip(1)
                        .map(|c| strip_md_inline(c))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" | ")
                });
            let visual_prompt = act_number
                .and_then(|n| prompts_by_act.get(&n))
                .and_then(|e| format_merged_prompt(e));
            let direction = match (&scene_dir, &visual_prompt) {
                (d, Some(p)) if !d.is_empty() => format!("{d}\n[Visual Prompt] {p}"),
                (_, Some(p)) => p.clone(),
                (d, None) => d.clone(),
            };
            shots.push(ParsedShot {
                act_number,
                title,
                direction,
                visual_prompt,
                duration_secs,
                duration_frames: duration_secs.saturating_mul(fps.max(1)),
                quality_tier: detect_shot_tier(&title_raw),
            });
        }
    }
    shots
}

pub(crate) fn parse_shots_from_headings(
    sections: &[MdSection<'_>],
    fps: u32,
    prompts_by_act: &BTreeMap<u32, Vec<(Option<String>, String)>>,
) -> Vec<ParsedShot> {
    let mut shots = Vec::new();
    let mut seen_acts = BTreeSet::new();

    for sec in sections {
        if sec.kind == SectionKind::Ignored || sec.kind == SectionKind::Characters {
            continue;
        }
        if let (SectionKind::SceneHeading(act_num), Some(ref h)) = (sec.kind, &sec.heading) {
            if seen_acts.insert(act_num) {
                let dur_secs = parse_duration_secs(h).unwrap_or(DEFAULT_SHOT_SECS).max(1);
                let visual_prompt = prompts_by_act
                    .get(&act_num)
                    .and_then(|e| format_merged_prompt(e));
                shots.push(ParsedShot {
                    act_number: Some(act_num),
                    title: strip_trailing_timecode_paren(h),
                    direction: visual_prompt.clone().unwrap_or_default(),
                    visual_prompt,
                    duration_secs: dur_secs,
                    duration_frames: dur_secs.saturating_mul(fps.max(1)),
                    quality_tier: detect_shot_tier(h),
                });
            }
        }
        for line in &sec.lines {
            if let Some(h3) = line.trim().strip_prefix("### ") {
                if let Some((act_num, _)) = parse_act_or_scene_number(h3) {
                    if seen_acts.insert(act_num) {
                        let clean = strip_md_inline(h3);
                        let dur_secs =
                            parse_duration_secs(&clean).unwrap_or(DEFAULT_SHOT_SECS).max(1);
                        let visual_prompt = prompts_by_act
                            .get(&act_num)
                            .and_then(|e| format_merged_prompt(e));
                        shots.push(ParsedShot {
                            act_number: Some(act_num),
                            title: strip_trailing_timecode_paren(&clean),
                            direction: visual_prompt.clone().unwrap_or_default(),
                            visual_prompt,
                            duration_secs: dur_secs,
                            duration_frames: dur_secs.saturating_mul(fps.max(1)),
                            quality_tier: detect_shot_tier(&clean),
                        });
                    }
                }
            }
        }
    }
    shots
}

fn is_group_block_header(inside: &str) -> bool {
    let low = strip_md_inline(inside).to_ascii_lowercase();
    low.contains("인물 대화")
        || low.contains("character dialogue")
        || low == "dialogue"
        || low == "대화"
}

fn is_kr_lang_label(label: &str) -> bool {
    let low = strip_md_inline(label).to_ascii_lowercase();
    matches!(low.as_str(), "kr" | "ko" | "한글" | "한국어")
        || low.starts_with("kr ")
        || low.starts_with("kr(")
        || low.starts_with("ko ")
        || low.starts_with("ko(")
}

fn is_en_lang_label(label: &str) -> bool {
    let low = strip_md_inline(label).to_ascii_lowercase();
    matches!(low.as_str(), "en" | "english" | "영문" | "영어")
        || low.starts_with("en ")
        || low.starts_with("en(")
}

fn is_metadata_label(label: &str) -> bool {
    let low = strip_md_inline(label).to_ascii_lowercase();
    const META: &[&str] = &[
        "작성 기준일",
        "프로젝트",
        "원본",
        "로컬",
        "google drive",
        "한국사 대응",
        "연출 등급",
        "목표 러닝타임",
        "검수 상태",
        "duration",
        "visual",
        "prompt",
        "bgm",
        "sound",
        "set_",
    ];
    META.iter().any(|k| low.starts_with(k) || low.contains("drive"))
}

pub(crate) fn parse_dialogue_lines(
    lines: &[&str],
    initial_act: Option<u32>,
    out_lines: &mut Vec<ParsedLine>,
) {
    let mut current_act = initial_act;
    let mut block_speaker: Option<String> = None;
    let mut last_line_active = false;
    let mut in_fence = false;

    for raw_line in lines {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || trimmed.is_empty()
            || trimmed.starts_with('|')
            || trimmed.starts_with("- [")
            || trimmed.starts_with("* [")
            || trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | ' '))
            || (trimmed.starts_with("*(") && trimmed.ends_with(")*"))
            || (trimmed.starts_with("_(") && trimmed.ends_with(")_"))
        {
            continue;
        }
        if trimmed.starts_with("### ") || trimmed.starts_with("## ") {
            if let Some((num, _)) = parse_act_or_scene_number(trimmed) {
                current_act = Some(num);
            }
            block_speaker = None;
            last_line_active = false;
            continue;
        }
        if trimmed.starts_with("**[") && trimmed.ends_with("]**") {
            let inside = &trimmed[3..trimmed.len() - 3];
            if is_group_block_header(inside) {
                block_speaker = None;
            } else {
                let sp = normalize_speaker_name(inside);
                block_speaker = (!sp.is_empty()).then_some(sp);
            }
            last_line_active = false;
            continue;
        }

        let body = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .unwrap_or(trimmed);
        let Some((raw_label, raw_val)) = split_label_and_value(body) else {
            continue;
        };
        if raw_val.is_empty() {
            continue;
        }

        if is_kr_lang_label(&raw_label) {
            let text = clean_spoken_text(&raw_val);
            if !text.is_empty() {
                let speaker = block_speaker
                    .clone()
                    .unwrap_or_else(|| "Narrator".to_string());
                let voice_id = infer_voice_id(&speaker);
                out_lines.push(ParsedLine {
                    act_number: current_act,
                    speaker,
                    text,
                    en_text: None,
                    voice_id,
                });
                last_line_active = true;
            }
            continue;
        }

        if is_en_lang_label(&raw_label) {
            let text = clean_spoken_text(&raw_val);
            if text.is_empty() {
                continue;
            }
            if last_line_active {
                if let Some(prev) = out_lines.last_mut() {
                    if prev.en_text.is_none() && prev.act_number == current_act {
                        prev.en_text = Some(text);
                        continue;
                    }
                }
            }
            let speaker = block_speaker
                .clone()
                .unwrap_or_else(|| "Narrator".to_string());
            let voice_id = infer_voice_id(&speaker);
            out_lines.push(ParsedLine {
                act_number: current_act,
                speaker,
                text,
                en_text: None,
                voice_id,
            });
            last_line_active = true;
            continue;
        }

        if is_metadata_label(&raw_label)
            || raw_label.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            continue;
        }
        let speaker = normalize_speaker_name(&raw_label);
        let text = clean_spoken_text(&raw_val);
        if speaker.is_empty() || text.is_empty() || speaker.chars().count() > 40 {
            continue;
        }
        let voice_id = infer_voice_id(&speaker);
        out_lines.push(ParsedLine {
            act_number: current_act,
            speaker,
            text,
            en_text: None,
            voice_id,
        });
        last_line_active = true;
    }
}

fn is_sets_heading_text(raw: &str) -> bool {
    let low = strip_md_inline(raw).to_ascii_lowercase();
    low.contains("spatial set")
        || low.contains("sets")
        || low == "set"
        || low.contains("배경 세트")
        || low.contains("세트 목록")
        || low.contains("세트")
}

fn extract_set_id_token(raw_label: &str) -> Option<String> {
    let clean = strip_md_inline(raw_label);
    clean
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .find(|tok| {
            let low = tok.to_ascii_lowercase();
            low.starts_with("set_") && tok.len() > 4
        })
        .map(ToOwned::to_owned)
}

fn humanize_set_name(set_id: &str, raw_label: &str) -> String {
    let clean = strip_md_inline(raw_label);
    let extra = clean.replace(set_id, "");
    let trimmed_extra = extra.trim_matches(|c: char| matches!(c, ' ' | '(' | ')' | '-' | ':'));
    if !trimmed_extra.is_empty() {
        return trimmed_extra.to_string();
    }
    let body = set_id
        .strip_prefix("set_")
        .or_else(|| set_id.strip_prefix("SET_"))
        .unwrap_or(set_id);
    let words: Vec<String> = body
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), ch.as_str()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        set_id.to_string()
    } else {
        words.join(" ")
    }
}

pub(crate) fn parse_sets_from_section(
    heading: Option<&str>,
    lines: &[&str],
    seen_ids: &mut BTreeSet<String>,
) -> Vec<SpatialSet> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_explicit_sets = heading.is_some_and(is_sets_heading_text);

    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(h3) = trimmed.strip_prefix("### ") {
            let low = strip_md_inline(h3).to_ascii_lowercase();
            if is_sets_heading_text(h3) {
                in_explicit_sets = true;
            } else if low.contains("프롬프트") || low.contains("prompt") {
                in_explicit_sets = false;
            }
            continue;
        }
        let Some(body) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        else {
            continue;
        };
        let Some((raw_label, raw_val)) = split_label_and_value(body) else {
            continue;
        };
        let explicit_token = extract_set_id_token(&raw_label);
        let set_id = if let Some(tok) = explicit_token {
            tok
        } else if in_explicit_sets && parse_act_or_scene_number(&raw_label).is_none() {
            let slug = slugify_ascii(&strip_md_inline(&raw_label));
            if slug.is_empty() {
                continue;
            }
            if slug.starts_with("set_") {
                slug
            } else {
                format!("set_{slug}")
            }
        } else {
            continue;
        };

        let dedup_key = set_id.to_ascii_lowercase();
        if !seen_ids.insert(dedup_key) {
            continue;
        }
        let name = humanize_set_name(&set_id, &raw_label);
        let description = strip_md_inline(&raw_val);
        let elements = build_starter_set_elements(&set_id, &name, &description);
        out.push(SpatialSet {
            id: set_id,
            name,
            description,
            ground_y: 0.0,
            elements,
            reference_images: Vec::new(),
        });
    }
    out
}
