//! Part (`부`) level hierarchy helpers above Act for `ProjectV4`.

use crate::v4::{ProjectV4, Shot};
use std::collections::BTreeSet;

/// Resolves an effective Part (`부`) label from an explicit `part_label` or by parsing a
/// leading Part prefix from `act_label`:
/// - `"1부 1막: ..."` -> `Some("1부")`
/// - `"2부 3막: ..."` -> `Some("2부")`
/// - `"Part 1 ..."` / `"Part 2 ..."` -> `Some("Part 1")` / `Some("Part 2")`
pub fn effective_part_label(part_label: Option<&str>, act_label: Option<&str>) -> Option<String> {
    if let Some(explicit) = part_label.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(explicit.to_string());
    }
    let act = act_label?.trim();
    if act.is_empty() {
        return None;
    }

    // 1. Leading Korean "<digits>부" prefix (e.g. "1부 1막: ...", "2부: ...", "1부")
    let digit_end = act
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digit_end > 0 {
        let rest = &act[digit_end..];
        if let Some(after_bu) = rest.strip_prefix("부") {
            let boundary_ok = after_bu.is_empty()
                || after_bu.starts_with(char::is_whitespace)
                || after_bu.starts_with(':')
                || after_bu.starts_with('-')
                || after_bu.starts_with('_')
                || after_bu.starts_with('/')
                || after_bu.starts_with('(');
            if boundary_ok {
                return Some(format!("{}부", &act[..digit_end]));
            }
        }
    }

    // 2. Leading English "Part <digits>" prefix (case-insensitive)
    if act.len() >= 5 && act[..4].eq_ignore_ascii_case("part") {
        let after_word = &act[4..];
        let trimmed_after = after_word.trim_start();
        if trimmed_after.len() < after_word.len() {
            let num_len = trimmed_after
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .count();
            if num_len > 0 {
                let tail = &trimmed_after[num_len..];
                let boundary_ok = tail.is_empty()
                    || tail.starts_with(char::is_whitespace)
                    || tail.starts_with(':')
                    || tail.starts_with('-')
                    || tail.starts_with('_')
                    || tail.starts_with('/')
                    || tail.starts_with('(');
                if boundary_ok {
                    return Some(format!("Part {}", &trimmed_after[..num_len]));
                }
            }
        }
    }

    None
}

/// Resolves the effective Part (`부`) label for a `Shot`.
pub fn effective_shot_part_label(shot: &Shot) -> Option<String> {
    effective_part_label(shot.part_label.as_deref(), shot.act_label.as_deref())
}

/// Matches a Part label against a user query (case-insensitive exact match, or bare digits
/// like `"1"` matching `"1부"` / `"Part 1"`).
pub fn part_label_matches(candidate: &str, query: &str) -> bool {
    let cand = candidate.trim();
    let q = query.trim();
    if cand.is_empty() || q.is_empty() {
        return false;
    }
    if cand.eq_ignore_ascii_case(q) {
        return true;
    }
    if q.bytes().all(|b| b.is_ascii_digit()) {
        return cand == format!("{q}부") || cand.eq_ignore_ascii_case(&format!("Part {q}"));
    }
    false
}

impl ProjectV4 {
    /// Returns ordered unique effective Part (`부`) labels across `chapter.shot_ids`.
    pub fn chapter_part_labels(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for shot_id in &self.chapter.shot_ids {
            if let Some(shot) = self.shot(shot_id) {
                if let Some(lbl) = effective_shot_part_label(shot) {
                    if seen.insert(lbl.clone()) {
                        out.push(lbl);
                    }
                }
            }
        }
        out
    }
}
