//! Direct read-only importer from `03_director/episodes/<episode_id>` into a complete
//! `vcue.project/v4` workspace (`vcue_project.json`, `vcue_history.json`, `vcue_models.json`,
//! and `vcue_cluster.json`).

use crate::director_schema::{
    build_cluster_config, load_character_heights, load_poses, load_props, load_raw_places,
    load_raw_props, read_json_dir, read_json_file, read_named_json_dir, DirAdaptedItem,
    DirBlocking, DirReadingItem, DirScene, DirShot, DirShotLine, DirStory,
};
use crate::import_director::validate_episode_id;
use crate::v4_import_blocking::build_v4_sets_and_blockings;
use crate::v4_script::{build_act_labels_by_scene, build_part_labels_by_scene, merge_story_script};
use crate::v4_workflow::save_v4_workspace_pair;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use vcue_grid::DEFAULT_FPS;
use vcue_job::{ClusterDispatcher, ModelCatalog, MODELS_V1_FILENAME};
use vcue_model::{
    audit_project_tiers, classify_shot_tier, effective_part_label, load_json, save_json_atomic,
    Chapter, ComputeClusterConfig, FileRef, FourViews, Line, ProjectHistoryV4, ProjectV4, Sheet,
    Shot, ShotLineRef, HISTORY_V4_FILENAME, PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};

const DEFAULT_OUTFIT_KO: &str = "신석기 생삼베 의복";

/// Summary report returned by `import_director_to_v4`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportV4Report {
    pub episode_id: String,
    pub source_dir: String,
    pub out_dir: String,
    pub project_path: PathBuf,
    pub history_path: PathBuf,
    pub models_path: PathBuf,
    pub cluster_path: PathBuf,
    pub chapter_id: String,
    pub chapter_title: String,
    pub shots_count: usize,
    pub lines_count: usize,
    pub sheets_count: usize,
    pub bgm_regions_count: usize,
    pub places_count: usize,
    pub props_count: usize,
    pub draft_shots: usize,
    pub standard_shots: usize,
    pub highlight_shots: usize,
    pub total_frames: u32,
    pub allow_live_gpu: bool,
    pub reserved_gpu_forbidden: bool,
    #[serde(default)]
    pub missing_face_sheets: Vec<String>,
}

fn sanitize_text(raw: &str) -> String {
    raw.replace('\u{00B7}', " ")
}

fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch == '-' || ch == '.' || ch == ' ' {
            if !out.ends_with('_') {
                out.push('_');
            }
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.to_string()
    }
}

fn short_char_key(character_id: &str) -> String {
    let tail = character_id.rsplit('_').next().unwrap_or(character_id);
    slugify(tail)
}

fn canonical_speaker_key(raw: &str) -> String {
    match raw.trim() {
        "noah" => "chr_era1_noah".to_string(),
        "shem" => "chr_era1_shem".to_string(),
        "ham" => "chr_era1_ham".to_string(),
        "japheth" => "chr_era1_japheth".to_string(),
        other => other.to_string(),
    }
}

fn speaker_label_ko(speaker_key: &str) -> String {
    match speaker_key {
        "god" => "하나님".to_string(),
        "narrator" => "내레이터".to_string(),
        "chr_era1_noah" => "노아".to_string(),
        "chr_era1_shem" => "셈".to_string(),
        "chr_era1_ham" => "함".to_string(),
        "chr_era1_japheth" => "야벳".to_string(),
        other => sanitize_text(other),
    }
}

fn voice_id_for_speaker(speaker_key: &str) -> String {
    match speaker_key {
        "god" => "voice_god".to_string(),
        "narrator" => "voice_narrator".to_string(),
        "chr_era1_noah" => "voice_noah".to_string(),
        "chr_era1_shem" => "voice_shem".to_string(),
        "chr_era1_ham" => "voice_ham".to_string(),
        "chr_era1_japheth" => "voice_japheth".to_string(),
        other => format!("voice_{}", short_char_key(other)),
    }
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() { None } else { Some(t.to_string()) }
}

fn resolve_line_content(
    shot: &DirShot,
    line: &DirShotLine,
    reading_map: &BTreeMap<&str, &DirReadingItem>,
    adapted_map: &BTreeMap<&str, &DirAdaptedItem>,
) -> (String, Option<String>, Option<String>) {
    let shot_speaker = shot
        .speaker
        .as_deref()
        .and_then(non_empty_trimmed)
        .unwrap_or_else(|| "narrator".to_string());

    if let Some(ref rid) = line.reading {
        if let Some(item) = reading_map.get(rid.as_str()) {
            let text = line.text_slice.clone().unwrap_or_else(|| item.text.clone());
            let tts = if line.text_slice.is_some() { None } else { item.tts_text.clone() };
            let speaker = non_empty_trimmed(&item.speaker).unwrap_or(shot_speaker);
            return (speaker, Some(text), tts);
        }
    }
    if let Some(ref aid) = line.adapted {
        if let Some(item) = adapted_map.get(aid.as_str()) {
            let text = line.text_slice.clone().unwrap_or_else(|| item.text.clone());
            let speaker = non_empty_trimmed(&item.speaker).unwrap_or(shot_speaker);
            return (speaker, Some(text), None);
        }
    }
    (shot_speaker, line.text_slice.clone(), None)
}

#[derive(Default)]
struct SheetAccum {
    forbid: BTreeSet<String>,
    face_path: Option<String>,
}

type SheetKey = (String, String, String);
type CollectedSheets = (
    Vec<Sheet>,
    BTreeMap<SheetKey, String>,
    BTreeMap<(String, String), String>,
    BTreeMap<String, String>,
);

fn collect_sheets(
    story: &DirStory,
    scenes: &[DirScene],
    shots: &[DirShot],
    blockings: &[(String, DirBlocking)],
) -> CollectedSheets {
    let scene_map: BTreeMap<&str, &DirScene> =
        scenes.iter().map(|s| (s.id.as_str(), s)).collect();

    // Map (scene_id, character_id, stage_id) -> outfit from scene definitions.
    let mut scene_outfit: BTreeMap<(String, String, String), String> = BTreeMap::new();
    let mut char_stage_outfit: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut entries: BTreeMap<SheetKey, SheetAccum> = BTreeMap::new();

    for sc in scenes {
        for p in &sc.people {
            let age = p
                .stage_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "adult".to_string());
            let outfit = p
                .costume_state
                .as_deref()
                .map(sanitize_text)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_OUTFIT_KO.to_string());
            scene_outfit.insert(
                (sc.id.clone(), p.character_id.clone(), age.clone()),
                outfit.clone(),
            );
            char_stage_outfit
                .entry((p.character_id.clone(), age.clone()))
                .or_insert_with(|| outfit.clone());
            let acc = entries
                .entry((p.character_id.clone(), age, outfit))
                .or_default();
            if acc.face_path.is_none() {
                if let Some(fp) = p
                    .face_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    acc.face_path = Some(fp.to_string());
                }
            }
            for f in &sc.forbid {
                acc.forbid.insert(sanitize_text(f));
            }
        }
    }

    for sh in shots {
        let sc_forbid = scene_map
            .get(sh.scene.as_str())
            .map(|sc| sc.forbid.as_slice())
            .unwrap_or(&[]);
        for p in &sh.people {
            let age = p
                .stage_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "adult".to_string());
            let outfit = scene_outfit
                .get(&(sh.scene.clone(), p.character_id.clone(), age.clone()))
                .or_else(|| char_stage_outfit.get(&(p.character_id.clone(), age.clone())))
                .cloned()
                .unwrap_or_else(|| DEFAULT_OUTFIT_KO.to_string());
            let acc = entries
                .entry((p.character_id.clone(), age, outfit))
                .or_default();
            for f in sc_forbid {
                acc.forbid.insert(sanitize_text(f));
            }
            for em in &sh.emotion {
                if em.who == p.character_id {
                    if let Some(ref avoid) = em.avoid_ko {
                        acc.forbid.insert(sanitize_text(avoid));
                    }
                }
            }
        }
    }

    for (_, blk) in blockings {
        for p in &blk.people {
            if !p.id.starts_with("chr_") {
                continue;
            }
            let age = p
                .stage
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "adult".to_string());
            let outfit = char_stage_outfit
                .get(&(p.id.clone(), age.clone()))
                .cloned()
                .unwrap_or_else(|| DEFAULT_OUTFIT_KO.to_string());
            let acc = entries.entry((p.id.clone(), age, outfit)).or_default();
            if acc.face_path.is_none() {
                if let Some(fp) = p
                    .face_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    acc.face_path = Some(fp.to_string());
                }
            }
        }
    }

    let mut sheets = Vec::with_capacity(entries.len());
    let mut key_to_id: BTreeMap<SheetKey, String> = BTreeMap::new();
    let mut char_age_to_id: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut explicit_face_paths: BTreeMap<String, String> = BTreeMap::new();
    let mut used_ids: BTreeSet<String> = BTreeSet::new();

    for ((character_id, age, outfit), mut acc) in entries {
        for fw in &story.rules.forbid_words {
            acc.forbid.insert(sanitize_text(fw));
        }
        let base_id = format!("sheet_{}_{}", short_char_key(&character_id), slugify(&age));
        let mut sheet_id = base_id.clone();
        let mut suffix = 2usize;
        while !used_ids.insert(sheet_id.clone()) {
            sheet_id = format!("{base_id}_{suffix}");
            suffix += 1;
        }
        key_to_id.insert(
            (character_id.clone(), age.clone(), outfit.clone()),
            sheet_id.clone(),
        );
        char_age_to_id
            .entry((character_id.clone(), age.clone()))
            .or_insert_with(|| sheet_id.clone());
        if let Some(fp) = acc.face_path {
            explicit_face_paths.insert(sheet_id.clone(), fp);
        }

        let resolved_name = speaker_label_ko(&character_id);
        let display_name = (resolved_name != character_id).then_some(resolved_name);
        let resolved_age = vcue_model::friendly_stage_age_label(&age, "ko");
        let age_label = (resolved_age != age).then_some(resolved_age);

        sheets.push(Sheet {
            id: sheet_id,
            character_id,
            age,
            display_name,
            age_label,
            outfit,
            views: FourViews::default(),
            forbid: acc.forbid.into_iter().collect(),
            locked: false,
        });
    }

    (sheets, key_to_id, char_age_to_id, explicit_face_paths)
}

fn build_shot_title(shot: &DirShot, scene: Option<&DirScene>) -> String {
    if let Some(ref pv) = shot.place_view {
        let cleaned = sanitize_text(pv).trim().to_string();
        if !cleaned.is_empty() {
            let kind_tag = shot
                .kind
                .as_deref()
                .map(sanitize_text)
                .unwrap_or_else(|| "shot".to_string());
            return format!("{} ({})", cleaned, kind_tag);
        }
    }
    if let Some(ref act) = shot.action_ko {
        let first = sanitize_text(act);
        let brief = first.split('.').next().unwrap_or(&first).trim();
        if !brief.is_empty() {
            return brief.chars().take(48).collect();
        }
    }
    if let Some(sc_title) = scene.and_then(|s| s.title_ko.as_deref()) {
        return format!("{} - {}", sanitize_text(sc_title), shot.id);
    }
    shot.id.clone()
}

fn build_shot_direction(shot: &DirShot) -> String {
    let mut parts: Vec<String> = Vec::new();
    if shot.must_review {
        if let Some(ref why) = shot.must_review_why {
            parts.push(format!("must_review: {}", sanitize_text(why)));
        } else {
            parts.push("must_review".to_string());
        }
    }
    if let Some(ref finish) = shot.finish_kind {
        let cleaned = sanitize_text(finish);
        if !cleaned.trim().is_empty() {
            parts.push(format!("[{cleaned}]"));
        }
    }
    if let Some(ref action) = shot.action_ko {
        let cleaned = sanitize_text(action);
        if !cleaned.trim().is_empty() {
            parts.push(cleaned);
        }
    }
    for em in &shot.emotion {
        if let Some(ref face) = em.face_ko {
            parts.push(format!("표정({}): {}", short_char_key(&em.who), sanitize_text(face)));
        }
    }
    if parts.is_empty() {
        format!("scene={} frames={}", shot.scene, shot.frames)
    } else {
        parts.join(" | ")
    }
}

fn resolve_explicit_face_path(
    director_root: &Path,
    ep_dir: &Path,
    raw: &str,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    let from_ep = ep_dir.join(p);
    if from_ep.is_file() {
        return Some(from_ep);
    }
    let from_root = director_root.join(p);
    if from_root.is_file() {
        return Some(from_root);
    }
    None
}

fn populate_explicit_sheet_faces(
    director_root: &Path,
    ep_dir: &Path,
    out_dir: &Path,
    sheets: &mut [Sheet],
    explicit_face_paths: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut missing = BTreeSet::new();
    for sheet in sheets {
        if sheet.views.face.is_some() {
            continue;
        }
        let resolved = explicit_face_paths
            .get(&sheet.id)
            .and_then(|raw| resolve_explicit_face_path(director_root, ep_dir, raw));
        let Some(src_face) = resolved else {
            missing.insert(sheet.id.clone());
            continue;
        };
        let ext = src_face
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "png".to_string());
        let rel = format!("sheets/{}_face.{ext}", slugify(&sheet.id));
        let dest_abs = out_dir.join(&rel);
        if let Some(parent) = dest_abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }
        fs::copy(&src_face, &dest_abs).map_err(|e| {
            format!(
                "failed to copy explicit face '{}' -> '{}': {e}",
                src_face.display(),
                dest_abs.display()
            )
        })?;
        let fref = FileRef::from_file(&dest_abs, rel)
            .map_err(|e| format!("failed to hash explicit face '{}': {e}", dest_abs.display()))?;
        sheet.views.face = Some(fref);
    }
    Ok(missing.into_iter().collect())
}

/// Import a read-only `03_director` episode directly into a `vcue.project/v4` workspace:
/// writes `vcue_project.json`, `vcue_history.json`, `vcue_models.json` (`allow_live_gpu=false`),
/// and `vcue_cluster.json` (preserving `reserved-llm:gpu7` ban) atomically.
pub fn import_director_to_v4(
    director_root: &Path,
    episode_id: &str,
    out_dir: &Path,
) -> Result<ImportV4Report, String> {
    validate_episode_id(episode_id)?;

    if out_dir.join(PROJECT_V4_FILENAME).exists() {
        return Err(format!(
            "refusing to overwrite existing {}: target directory '{}' already contains a VCUE v4 project",
            PROJECT_V4_FILENAME,
            out_dir.display()
        ));
    }

    let ep_dir = director_root.join("episodes").join(episode_id);
    if !ep_dir.is_dir() {
        return Err(format!("episode directory not found: {}", ep_dir.display()));
    }

    let story: DirStory = read_json_file(&ep_dir.join("story.json"))?;
    let scenes: Vec<DirScene> = read_json_dir(&ep_dir.join("scenes"))?;
    let dir_shots: Vec<DirShot> = read_json_dir(&ep_dir.join("shots"))?;
    let blockings: Vec<(String, DirBlocking)> = read_named_json_dir(&ep_dir.join("blocking"))?;

    let raw_places = load_raw_places(&director_root.join("library").join("places"))?;
    let props = load_props(&director_root.join("library").join("props"))?;
    let raw_props = load_raw_props(&director_root.join("library").join("props"))?;
    let poses = load_poses(&director_root.join("library").join("poses"))?;
    let char_heights = load_character_heights(director_root);
    let cluster = build_cluster_config(&director_root.join("config").join("studio_servers.json"))?;
    let dispatcher = ClusterDispatcher::new(cluster.clone())
        .map_err(|e| format!("invalid cluster configuration: {e}"))?;
    if !dispatcher.config().is_forbidden_gpu("reserved-llm", 7) {
        return Err("cluster guard violation: reserved-llm:gpu7 must remain forbidden".to_string());
    }

    let scene_map: BTreeMap<&str, &DirScene> =
        scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let shot_map: BTreeMap<&str, &DirShot> =
        dir_shots.iter().map(|s| (s.id.as_str(), s)).collect();
    let reading_map: BTreeMap<&str, &DirReadingItem> =
        story.reading.iter().map(|r| (r.id.as_str(), r)).collect();
    let adapted_map: BTreeMap<&str, &DirAdaptedItem> =
        story.adapted.iter().map(|a| (a.id.as_str(), a)).collect();

    let mut ordered_shot_ids: Vec<String> = Vec::new();
    let mut seen_shots: BTreeSet<String> = BTreeSet::new();
    for act in &story.acts {
        for sc_id in &act.scenes {
            if let Some(sc) = scene_map.get(sc_id.as_str()) {
                for sh_id in &sc.shots {
                    if shot_map.contains_key(sh_id.as_str()) && seen_shots.insert(sh_id.clone()) {
                        ordered_shot_ids.push(sh_id.clone());
                    }
                }
            }
        }
    }
    for sh in &dir_shots {
        if seen_shots.insert(sh.id.clone()) {
            ordered_shot_ids.push(sh.id.clone());
        }
    }

    let (width, height) = blockings
        .iter()
        .flat_map(|(_, b)| b.cameras.iter())
        .find_map(|c| Some((c.width?, c.height?)))
        .unwrap_or((1280, 720));

    let (sheets, sheet_key_map, char_age_sheet_map, explicit_face_paths) =
        collect_sheets(&story, &scenes, &dir_shots, &blockings);

    let mut scene_outfit: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for sc in &scenes {
        for p in &sc.people {
            let age = p
                .stage_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "adult".to_string());
            let outfit = p
                .costume_state
                .as_deref()
                .map(sanitize_text)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_OUTFIT_KO.to_string());
            scene_outfit.insert((sc.id.clone(), p.character_id.clone(), age), outfit);
        }
    }

    let (sets, mut shot_blockings) = build_v4_sets_and_blockings(
        &ordered_shot_ids,
        &shot_map,
        &scene_map,
        &blockings,
        &raw_places,
        &poses,
        &raw_props,
        &char_heights,
    )?;

    let act_labels_by_scene = build_act_labels_by_scene(&story.acts);
    let part_labels_by_scene = build_part_labels_by_scene(&story.acts);
    let mut shot_act_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut shot_part_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut subtitle_only_adapted_ids: BTreeSet<String> = BTreeSet::new();
    let mut lines: Vec<Line> = Vec::new();
    let mut shots: Vec<Shot> = Vec::with_capacity(ordered_shot_ids.len());

    for shot_id in &ordered_shot_ids {
        let dir_shot = shot_map[shot_id.as_str()];
        let duration_frames = dir_shot.frames.max(1);
        let mut shot_lines: Vec<ShotLineRef> = Vec::new();

        for (idx, line_ref) in dir_shot.lines.iter().enumerate() {
            let reading_item_say = line_ref
                .reading
                .as_deref()
                .and_then(|rid| reading_map.get(rid))
                .and_then(|item| item.say.as_deref())
                .map(str::trim);
            let subtitle_only = line_ref.track.as_deref().map(str::trim) == Some("subtitle_only")
                || reading_item_say == Some("subtitle_only");
            if subtitle_only {
                if let Some(ref aid) = line_ref.adapted {
                    subtitle_only_adapted_ids.insert(aid.clone());
                }
            }
            let (raw_speaker, resolved_text, resolved_tts) =
                resolve_line_content(dir_shot, line_ref, &reading_map, &adapted_map);
            let Some(text) = resolved_text else {
                continue;
            };
            let speaker_key = canonical_speaker_key(&raw_speaker);
            let line_id = format!("line_{}_{:02}", slugify(&dir_shot.id), idx + 1);
            let offset_frames = line_ref
                .at_frame
                .or_else(|| dir_shot.breath.as_ref().map(|b| b.before_frames))
                .unwrap_or(0)
                .min(duration_frames.saturating_sub(1));

            lines.push(Line {
                id: line_id.clone(),
                speaker: speaker_label_ko(&speaker_key),
                text: sanitize_text(&text),
                tts_text: if subtitle_only { None } else { resolved_tts.map(|s| sanitize_text(&s)) },
                voice_id: if subtitle_only { String::new() } else { voice_id_for_speaker(&speaker_key) },
                audio: None,
                audio_text_sha256: None,
                subtitle_only,
            });
            shot_lines.push(ShotLineRef {
                line_id,
                offset_frames,
            });
        }

        let mut shot_sheet_ids: Vec<String> = Vec::new();
        for p in &dir_shot.people {
            let age = p
                .stage_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "adult".to_string());
            let outfit = scene_outfit
                .get(&(dir_shot.scene.clone(), p.character_id.clone(), age.clone()))
                .cloned()
                .unwrap_or_else(|| DEFAULT_OUTFIT_KO.to_string());
            let resolved_sid = sheet_key_map
                .get(&(p.character_id.clone(), age.clone(), outfit))
                .or_else(|| char_age_sheet_map.get(&(p.character_id.clone(), age)))
                .cloned();
            if let Some(sid) = resolved_sid {
                if !shot_sheet_ids.contains(&sid) {
                    shot_sheet_ids.push(sid);
                }
            }
        }

        let title = build_shot_title(dir_shot, scene_map.get(dir_shot.scene.as_str()).copied());
        let direction = build_shot_direction(dir_shot);
        let quality_tier = classify_shot_tier(
            &title,
            &direction,
            shot_lines.len(),
            shot_sheet_ids.len(),
            dir_shot.must_review,
        );

        let act_label = act_labels_by_scene.get(&dir_shot.scene).cloned();
        let part_label = part_labels_by_scene
            .get(&dir_shot.scene)
            .cloned()
            .or_else(|| effective_part_label(None, act_label.as_deref()));
        if let Some(ref lbl) = act_label {
            shot_act_labels.insert(dir_shot.id.clone(), lbl.clone());
        }
        if let Some(ref plbl) = part_label {
            shot_part_labels.insert(dir_shot.id.clone(), plbl.clone());
        }

        shots.push(Shot {
            id: dir_shot.id.clone(),
            title,
            direction,
            duration_frames,
            lines: shot_lines,
            sheet_ids: shot_sheet_ids,
            selected_take_id: None,
            approved_take_id: None,
            quality_tier,
            blocking: shot_blockings.remove(&dir_shot.id),
            first_frames: Vec::new(),
            selected_first_frame_id: None,
            approved_first_frame_id: None,
            no_first_frame: false,
            part_label,
            act_label,
        });
    }

    let chapter_script = merge_story_script(
        &story,
        &ordered_shot_ids,
        &shot_part_labels,
        &shot_act_labels,
        &subtitle_only_adapted_ids,
    );
    let chapter_id = format!("ch_{}", slugify(&story.id));
    let chapter_title = sanitize_text(&story.title_ko);
    let mut project = ProjectV4 {
        schema: SCHEMA_PROJECT_V4.to_string(),
        chapter: Chapter {
            schema: "vcue.chapter/v4".to_string(),
            id: chapter_id.clone(),
            title: chapter_title.clone(),
            fps: DEFAULT_FPS,
            width,
            height,
            shot_ids: ordered_shot_ids,
            // Clean silence gaps until BgmMusic stage synthesizes or imports real BGM WAVs.
            bgm_regions: Vec::new(),
            bgm_candidates: Vec::new(),
            selected_bgm_candidate_id: None,
            script: chapter_script,
            bgm_mix: None,
            bgm_dips: Vec::new(),
        },
        lines,
        shots,
        takes: Vec::new(),
        repairs: Vec::new(),
        sheets,
        sets,
        objects: Vec::new(),
    };

    project
        .validate()
        .map_err(|e| format!("imported v4 project validation failed: {e}"))?;

    let mut history = ProjectHistoryV4::new();
    history.selected_shot_id = project.chapter.shot_ids.first().cloned();
    history.playhead_frame = 0;

    let catalog = ModelCatalog::default_pre_gpu();
    catalog
        .validate()
        .map_err(|e| format!("default model catalog validation failed: {e}"))?;

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("failed to create out_dir '{}': {e}", out_dir.display()))?;

    let missing_face_sheets = populate_explicit_sheet_faces(
        director_root,
        &ep_dir,
        out_dir,
        &mut project.sheets,
        &explicit_face_paths,
    )?;

    let project_path = out_dir.join(PROJECT_V4_FILENAME);
    let history_path = out_dir.join(HISTORY_V4_FILENAME);
    let models_path = out_dir.join(MODELS_V1_FILENAME);
    let cluster_path = out_dir.join("vcue_cluster.json");

    save_v4_workspace_pair(out_dir, &project, &history)?;
    catalog
        .save_atomic(&models_path)
        .map_err(|e| format!("save {}: {e}", models_path.display()))?;
    save_json_atomic(&cluster_path, &cluster)
        .map_err(|e| format!("save {}: {e}", cluster_path.display()))?;

    // Round-trip verification of all persisted artifacts
    let verified_project =
        ProjectV4::load(&project_path).map_err(|e| format!("project round-trip failed: {e}"))?;
    verified_project
        .validate()
        .map_err(|e| format!("project round-trip validation failed: {e}"))?;
    let verified_models =
        ModelCatalog::load(&models_path).map_err(|e| format!("models round-trip failed: {e}"))?;
    let verified_cluster: ComputeClusterConfig =
        load_json(&cluster_path).map_err(|e| format!("cluster round-trip failed: {e}"))?;

    let tier_summary = audit_project_tiers(&verified_project);

    Ok(ImportV4Report {
        episode_id: episode_id.to_string(),
        source_dir: director_root.display().to_string(),
        out_dir: out_dir.display().to_string(),
        project_path,
        history_path,
        models_path,
        cluster_path,
        chapter_id,
        chapter_title,
        shots_count: verified_project.shots.len(),
        lines_count: verified_project.lines.len(),
        sheets_count: verified_project.sheets.len(),
        bgm_regions_count: verified_project.chapter.bgm_regions.len(),
        places_count: raw_places.len(),
        props_count: props.len(),
        draft_shots: tier_summary.draft_shots,
        standard_shots: tier_summary.standard_shots,
        highlight_shots: tier_summary.highlight_shots,
        total_frames: verified_project.total_frames(),
        allow_live_gpu: verified_models.allow_live_gpu,
        reserved_gpu_forbidden: verified_cluster.is_forbidden_gpu("reserved-llm", 7),
        missing_face_sheets,
    })
}
