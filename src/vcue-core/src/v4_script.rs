//! Whole-chapter Bible script assembly (`story.json` `acts[]` + `reading[]` + `adapted[]`),
//! user-facing direction text cleaning, and fallback synthesis for non-`import-v4` projects.

use crate::director_schema::{DirAct, DirStory};
use std::collections::{BTreeMap, BTreeSet};
use vcue_model::{effective_part_label, effective_shot_part_label, ProjectV4, ScriptEntry};

fn sanitize_script_text(raw: &str) -> String {
    raw.replace('\u{00B7}', " ")
}

fn is_internal_direction_meta(seg: &str) -> bool {
    let lower = seg.trim().to_ascii_lowercase();
    lower == "must_review"
        || lower.starts_with("must_review:")
        || lower == "avoid"
        || lower.starts_with("avoid:")
}

/// Strips leading internal bracketed tags (e.g. `[silent_person_20step] | `, `[lipsync_...] | `,
/// `[foo_bar] `) and internal metadata segments (`must_review: ...`, `avoid: ...`) so user-facing
/// screens display pure readable shot direction text.
pub fn clean_user_facing_direction(raw: &str) -> String {
    let clean = sanitize_script_text(raw);
    let mut kept: Vec<&str> = Vec::new();
    for part in clean.split('|') {
        let mut s = part.trim();
        if s.is_empty() || is_internal_direction_meta(s) {
            continue;
        }
        loop {
            if let Some(after_open) = s.strip_prefix('[') {
                if let Some(close_idx) = after_open.find(']') {
                    s = after_open[close_idx + 1..].trim_start();
                    continue;
                }
            }
            break;
        }
        if s.is_empty() || is_internal_direction_meta(s) {
            continue;
        }
        kept.push(s);
    }
    kept.join(" | ")
}

/// Maps each scene ID to its parent act's sanitized Korean label (`label_ko`).
pub(crate) fn build_act_labels_by_scene(acts: &[DirAct]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for act in acts {
        let Some(label) = act
            .label_ko
            .as_deref()
            .map(sanitize_script_text)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        for sc_id in &act.scenes {
            map.insert(sc_id.clone(), label.clone());
        }
    }
    map
}

/// Maps each scene ID to its parent act's resolved Part (`부`) label using explicit
/// `DirAct.part_label` / `DirAct.part` or parsing a leading Part prefix from `label_ko`.
pub(crate) fn build_part_labels_by_scene(acts: &[DirAct]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for act in acts {
        let explicit = act
            .part_label
            .as_deref()
            .or(act.part.as_deref())
            .map(sanitize_script_text);
        let act_lbl = act.label_ko.as_deref().map(sanitize_script_text);
        let Some(part_lbl) = effective_part_label(explicit.as_deref(), act_lbl.as_deref()) else {
            continue;
        };
        for sc_id in &act.scenes {
            map.insert(sc_id.clone(), part_lbl.clone());
        }
    }
    map
}

/// Merge `story.reading[]` and `story.adapted[]` in exact chapter shot order, preserving
/// sequence order within each shot (`reading[]` first, `adapted[]` with `adapted: true` and
/// `verse: None`), attaching each shot's `part_label` and `act_label`.
pub(crate) fn merge_story_script(
    story: &DirStory,
    ordered_shot_ids: &[String],
    shot_part_labels: &BTreeMap<String, String>,
    shot_act_labels: &BTreeMap<String, String>,
    subtitle_only_adapted_ids: &BTreeSet<String>,
) -> Vec<ScriptEntry> {
    let shot_rank: BTreeMap<&str, usize> = ordered_shot_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let mut keyed: Vec<((usize, u8, usize), ScriptEntry)> =
        Vec::with_capacity(story.reading.len() + story.adapted.len());

    for (seq, item) in story.reading.iter().enumerate() {
        let shot_id = item
            .shot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let rank = shot_id
            .as_deref()
            .and_then(|sid| shot_rank.get(sid).copied())
            .unwrap_or(usize::MAX);
        let act_label = shot_id
            .as_deref()
            .and_then(|sid| shot_act_labels.get(sid).cloned());
        let part_label = shot_id
            .as_deref()
            .and_then(|sid| shot_part_labels.get(sid).cloned())
            .or_else(|| effective_part_label(None, act_label.as_deref()));
        let say = item
            .say
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("voice")
            .to_string();
        let verse = item
            .verse
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_script_text);
        keyed.push((
            (rank, 0, seq),
            ScriptEntry {
                id: item.id.clone(),
                verse,
                speaker: sanitize_script_text(&item.speaker),
                say,
                shot_id,
                text: sanitize_script_text(&item.text),
                part_label,
                act_label,
                adapted: false,
            },
        ));
    }

    for (seq, item) in story.adapted.iter().enumerate() {
        let shot_id = item
            .shot
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let rank = shot_id
            .as_deref()
            .and_then(|sid| shot_rank.get(sid).copied())
            .unwrap_or(usize::MAX);
        let act_label = shot_id
            .as_deref()
            .and_then(|sid| shot_act_labels.get(sid).cloned());
        let part_label = shot_id
            .as_deref()
            .and_then(|sid| shot_part_labels.get(sid).cloned())
            .or_else(|| effective_part_label(None, act_label.as_deref()));
        let say = if subtitle_only_adapted_ids.contains(&item.id) {
            "subtitle_only".to_string()
        } else {
            "voice".to_string()
        };
        keyed.push((
            (rank, 1, seq),
            ScriptEntry {
                id: item.id.clone(),
                verse: None,
                speaker: sanitize_script_text(&item.speaker),
                say,
                shot_id,
                text: sanitize_script_text(&item.text),
                part_label,
                act_label,
                adapted: true,
            },
        ));
    }

    keyed.sort_by_key(|(k, _)| *k);
    keyed.into_iter().map(|(_, entry)| entry).collect()
}

/// Returns `project.chapter.script` when non-empty; otherwise synthesizes a chapter-ordered
/// `Vec<ScriptEntry>` from `project.shots` + `project.lines` so non-`import-v4` projects also
/// render a complete interactive script panel in V0 Watch mode.
pub fn effective_chapter_script(project: &ProjectV4) -> Vec<ScriptEntry> {
    if !project.chapter.script.is_empty() {
        return project.chapter.script.clone();
    }

    let mut entries = Vec::new();
    for (shot_idx, shot_id) in project.chapter.shot_ids.iter().enumerate() {
        let Some(shot) = project.shot(shot_id) else {
            continue;
        };
        if shot.lines.is_empty() {
            continue;
        }
        let part_label = effective_shot_part_label(shot);
        for (line_idx, lref) in shot.lines.iter().enumerate() {
            let Some(line) = project.line(&lref.line_id) else {
                continue;
            };
            entries.push(ScriptEntry {
                id: line.id.clone(),
                verse: Some(format!("{}:{}", shot_idx + 1, line_idx + 1)),
                speaker: line.speaker.clone(),
                say: if line.subtitle_only {
                    "subtitle_only".to_string()
                } else {
                    "voice".to_string()
                },
                shot_id: Some(shot.id.clone()),
                text: line.text.clone(),
                part_label: part_label.clone(),
                act_label: shot.act_label.clone(),
                adapted: false,
            });
        }
    }

    if entries.is_empty() {
        for (shot_idx, shot_id) in project.chapter.shot_ids.iter().enumerate() {
            let Some(shot) = project.shot(shot_id) else {
                continue;
            };
            let text = if !shot.direction.trim().is_empty() {
                shot.direction.clone()
            } else {
                shot.title.clone()
            };
            entries.push(ScriptEntry {
                id: format!("shot_script_{}", shot.id),
                verse: Some(format!("1:{}", shot_idx + 1)),
                speaker: "narrator".to_string(),
                say: "subtitle_only".to_string(),
                shot_id: Some(shot.id.clone()),
                text,
                part_label: effective_shot_part_label(shot),
                act_label: shot.act_label.clone(),
                adapted: false,
            });
        }
    }

    entries
}
