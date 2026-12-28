//! Whole-chapter Bible script assembly (`story.json` `acts[]` + `reading[]` + `adapted[]`)
//! and fallback synthesis for non-`import-v4` projects.

use crate::director_schema::{DirAct, DirStory};
use std::collections::{BTreeMap, BTreeSet};
use vcue_model::{ProjectV4, ScriptEntry};

fn sanitize_script_text(raw: &str) -> String {
    raw.replace('\u{00B7}', " ")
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

/// Merge `story.reading[]` and `story.adapted[]` in exact chapter shot order, preserving
/// sequence order within each shot (`reading[]` first, `adapted[]` with `adapted: true` and
/// `verse: None`), attaching each shot's `act_label`.
pub(crate) fn merge_story_script(
    story: &DirStory,
    ordered_shot_ids: &[String],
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
                act_label: shot.act_label.clone(),
                adapted: false,
            });
        }
    }

    entries
}
