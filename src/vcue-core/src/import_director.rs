//! Read-only importer from `03_director` episode + library + studio server JSONs
//! into VCUE Canon schemas (`vcue_assets.json`, `vcue_timeline.json`, `vcue_cluster.json`).

use crate::director_schema::{
    build_cluster_config, load_places, load_props, read_json_dir, read_json_file,
    read_named_json_dir, DirAdaptedItem, DirBlocking, DirBlockingPerson, DirReadingItem, DirScene,
    DirShot, DirShotLine, DirStory,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use vcue_block::route_camera_by_yaw;
use vcue_grid::{
    frames_to_ms, render_frames_with_head_trim, ripple_sync, DEFAULT_FPS, DEFAULT_HEAD_TRIM,
};
use vcue_model::{
    load_json, save_json_atomic, AgeStage, AssetBible, AudioCue, BgmCue, CanonicalAngle,
    CharacterAsset, ColorSpace, ComputeClusterConfig, GenesisDraftMeta, LatentGrid, MicroSegment,
    PlaceAsset, PropAsset, SegmentStatus, Timeline, ViewSheetRef, VoiceProfile, SCHEMA_ASSETS,
    SCHEMA_TIMELINE,
};

/// Summary report returned by `import_director_episode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub episode_id: String,
    pub source_dir: String,
    pub out_dir: String,
    pub assets_path: String,
    pub timeline_path: String,
    pub cluster_path: String,
    pub characters_count: usize,
    pub places_count: usize,
    pub props_count: usize,
    pub voices_count: usize,
    pub bgm_cues_count: usize,
    pub segments_count: usize,
    pub audio_cues_count: usize,
    pub must_review_count: usize,
    pub total_frames: u32,
    pub reserved_gpu_forbidden: bool,
}

/// Validate `episode_id` against `gen_08` and path-traversal guards.
pub fn validate_episode_id(episode_id: &str) -> Result<(), String> {
    let trimmed = episode_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || lower.contains("gen_08")
        || lower.contains("gen08")
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(format!(
            "refusing unsafe or protected episode_id '{episode_id}': gen_08 and path traversal are strictly forbidden"
        ));
    }
    Ok(())
}

/// Import a read-only `03_director` episode into `out_dir`:
/// writes `vcue_assets.json`, `vcue_timeline.json`, and `vcue_cluster.json` atomically.
pub fn import_director_episode(
    director_root: &Path,
    episode_id: &str,
    out_dir: &Path,
) -> Result<ImportReport, String> {
    validate_episode_id(episode_id)?;

    let ep_dir = director_root.join("episodes").join(episode_id);
    if !ep_dir.is_dir() {
        return Err(format!("episode directory not found: {}", ep_dir.display()));
    }

    let story: DirStory = read_json_file(&ep_dir.join("story.json"))?;
    let scenes: Vec<DirScene> = read_json_dir(&ep_dir.join("scenes"))?;
    let shots: Vec<DirShot> = read_json_dir(&ep_dir.join("shots"))?;
    let blockings: Vec<(String, DirBlocking)> = read_named_json_dir(&ep_dir.join("blocking"))?;

    let places = load_places(&director_root.join("library").join("places"))?;
    let props = load_props(&director_root.join("library").join("props"))?;

    let cluster = build_cluster_config(&director_root.join("config").join("studio_servers.json"))?;
    let assets = build_asset_bible(
        episode_id,
        &story,
        &scenes,
        &shots,
        &blockings,
        places,
        props,
    );
    let timeline = build_timeline(&story, &scenes, &shots, &blockings, &assets);

    fs::create_dir_all(out_dir)
        .map_err(|e| format!("failed to create out_dir '{}': {e}", out_dir.display()))?;

    let assets_path = out_dir.join("vcue_assets.json");
    let timeline_path = out_dir.join("vcue_timeline.json");
    let cluster_path = out_dir.join("vcue_cluster.json");

    save_json_atomic(&assets_path, &assets)
        .map_err(|e| format!("failed to save vcue_assets.json: {e}"))?;
    save_json_atomic(&timeline_path, &timeline)
        .map_err(|e| format!("failed to save vcue_timeline.json: {e}"))?;
    save_json_atomic(&cluster_path, &cluster)
        .map_err(|e| format!("failed to save vcue_cluster.json: {e}"))?;

    // Round-trip validation through vcue-model schemas
    let _: AssetBible =
        load_json(&assets_path).map_err(|e| format!("assets round-trip failed: {e}"))?;
    let _: Timeline =
        load_json(&timeline_path).map_err(|e| format!("timeline round-trip failed: {e}"))?;
    let validated_cluster: ComputeClusterConfig =
        load_json(&cluster_path).map_err(|e| format!("cluster round-trip failed: {e}"))?;

    let must_review_count = timeline.segments.iter().filter(|s| s.must_review).count();

    Ok(ImportReport {
        episode_id: episode_id.to_string(),
        source_dir: director_root.display().to_string(),
        out_dir: out_dir.display().to_string(),
        assets_path: assets_path.display().to_string(),
        timeline_path: timeline_path.display().to_string(),
        cluster_path: cluster_path.display().to_string(),
        characters_count: assets.characters.len(),
        places_count: assets.places.len(),
        props_count: assets.props.len(),
        voices_count: assets.voices.len(),
        bgm_cues_count: assets.bgm_cues.len(),
        segments_count: timeline.segments.len(),
        audio_cues_count: timeline.audio_cues.len(),
        must_review_count,
        total_frames: timeline.total_frames(),
        reserved_gpu_forbidden: validated_cluster.is_forbidden_gpu("reserved-llm", 7),
    })
}

// ---------------------------------------------------------------------------
// AssetBible Builder
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CharAccum {
    stages: BTreeMap<String, String>,
    color_rgb: Option<[u8; 3]>,
    mannequins: BTreeSet<String>,
    traits: BTreeSet<String>,
    forbid: BTreeSet<String>,
}

fn build_asset_bible(
    episode_id: &str,
    story: &DirStory,
    scenes: &[DirScene],
    shots: &[DirShot],
    blockings: &[(String, DirBlocking)],
    places: Vec<PlaceAsset>,
    props: Vec<PropAsset>,
) -> AssetBible {
    let mut chars: BTreeMap<String, CharAccum> = BTreeMap::new();

    for sc in scenes {
        for p in &sc.people {
            let acc = chars.entry(p.character_id.clone()).or_default();
            if let Some(ref st) = p.stage_id {
                let wardrobe = p
                    .costume_state
                    .clone()
                    .unwrap_or_else(|| "Era 1 raw hemp garment".to_string());
                acc.stages.entry(st.clone()).or_insert(wardrobe);
            }
            if let Some(ref c) = p.costume_state {
                acc.traits.insert(c.clone());
            }
            for f in &sc.forbid {
                acc.forbid.insert(f.clone());
            }
        }
    }

    for sh in shots {
        for p in &sh.people {
            let acc = chars.entry(p.character_id.clone()).or_default();
            if let Some(ref st) = p.stage_id {
                acc.stages
                    .entry(st.clone())
                    .or_insert_with(|| "Era 1 raw hemp garment".to_string());
            }
        }
        for em in &sh.emotion {
            let acc = chars.entry(em.who.clone()).or_default();
            if let Some(ref f) = em.face_ko {
                acc.traits.insert(f.clone());
            }
            if let Some(ref e) = em.eyes_ko {
                acc.traits.insert(e.clone());
            }
            if let Some(ref a) = em.avoid_ko {
                acc.forbid.insert(a.clone());
            }
        }
    }

    for (_, blk) in blockings {
        for p in &blk.people {
            let acc = chars.entry(p.id.clone()).or_default();
            if let Some(rgb) = p.color_rgb {
                acc.color_rgb.get_or_insert(rgb);
            }
            if let Some(ref m) = p.mannequin {
                acc.mannequins.insert(m.clone());
            }
            if let Some(ref st) = p.stage {
                acc.stages
                    .entry(st.clone())
                    .or_insert_with(|| "Era 1 raw hemp garment".to_string());
            }
        }
    }

    for ad in &story.adapted {
        if ad.speaker.starts_with("chr_") {
            chars.entry(ad.speaker.clone()).or_default();
        }
        if let Some(ref to) = ad.to {
            if to.starts_with("chr_") {
                chars.entry(to.clone()).or_default();
            }
        }
    }

    let voices = build_voices(story, shots);
    let voice_by_speaker: BTreeMap<String, String> = voices
        .iter()
        .map(|v| (v.speaker.clone(), v.id.clone()))
        .collect();

    let mut characters = Vec::with_capacity(chars.len());
    for (id, mut acc) in chars {
        for fw in &story.rules.forbid_words {
            acc.forbid.insert(fw.clone());
        }
        let (name_ko, name_en, default_rgb) = character_identity(&id);
        let color_rgb = acc.color_rgb.unwrap_or(default_rgb);
        let color_hex = format!("#{:02x}{:02x}{:02x}", color_rgb[0], color_rgb[1], color_rgb[2]);
        let (height_cm, face_height_m, shoulder_width_m) =
            mannequin_metrics(&id, &acc.mannequins);

        let views = CanonicalAngle::ALL
            .iter()
            .map(|&angle| {
                let slug = match angle {
                    CanonicalAngle::Front0 => "0",
                    CanonicalAngle::LeftNeg90 => "neg90",
                    CanonicalAngle::RightPos90 => "pos90",
                    CanonicalAngle::Back180 => "180",
                };
                ViewSheetRef {
                    angle,
                    image_path: format!("assets/characters/{id}/turnaround_{slug}.png"),
                    sha256: None,
                    locked: true,
                }
            })
            .collect();

        let stages = acc
            .stages
            .into_iter()
            .map(|(st_id, wardrobe)| build_age_stage(&st_id, wardrobe, &color_hex))
            .collect();

        let voice_profile_id = voice_by_speaker.get(&id).cloned().or_else(|| {
            let short = short_speaker_key(&id);
            voice_by_speaker.get(&short).cloned()
        });

        characters.push(CharacterAsset {
            id,
            name_ko: name_ko.to_string(),
            name_en: name_en.to_string(),
            height_cm,
            face_height_m,
            shoulder_width_m,
            color_rgb,
            views,
            stages,
            voice_profile_id,
            traits: acc.traits.into_iter().collect(),
            forbid: acc.forbid.into_iter().collect(),
        });
    }

    let bgm_cues = build_bgm_cues(story);

    AssetBible {
        schema: SCHEMA_ASSETS.to_string(),
        id: format!("assets_{}", story.id),
        meta: GenesisDraftMeta {
            book: story.book.clone(),
            chapter: story.chapter,
            title_ko: story.title_ko.clone(),
            era_ko: story.era_ko.clone(),
            canon_ko: story.canon.ko.clone(),
            canon_en: story.canon.en.clone(),
            v3_source: Some(format!("03_director/episodes/{episode_id}/story.json")),
        },
        characters,
        props,
        places,
        voices,
        bgm_cues,
    }
}

fn character_identity(id: &str) -> (&'static str, &'static str, [u8; 3]) {
    match id {
        "chr_era1_noah" => ("노아", "Noah", [166, 139, 109]),
        "chr_era1_shem" => ("셈", "Shem", [238, 224, 200]),
        "chr_era1_ham" => ("함", "Ham", [78, 66, 56]),
        "chr_era1_japheth" => ("야벳", "Japheth", [146, 91, 50]),
        _ => ("인물", "Character", [160, 140, 120]),
    }
}

fn mannequin_metrics(id: &str, mannequins: &BTreeSet<String>) -> (f32, f32, f32) {
    if mannequins.contains("elderly") || id.ends_with("_noah") {
        (170.0, 0.23, 0.45)
    } else if mannequins.contains("adult_female") {
        (160.0, 0.21, 0.40)
    } else {
        (172.0, 0.23, 0.46)
    }
}

fn build_age_stage(stage_id: &str, wardrobe_summary: String, color_hex: &str) -> AgeStage {
    let (label_ko, apparent_age, beard, hair) = match stage_id {
        "young33" => ("청장년 (홍수 직후)", "33", "짧고 단정한 검은 수염", "어깨 위 묶은 검은 머리"),
        "graying" => ("중노년 (첫 흰 가닥)", "55+", "흰 가닥이 섞인 굵은 수염", "희끗하게 센 긴 머리"),
        "late20s" => ("20대 후반", "28", "짧은 수염", "어깨 길이 검은 머리"),
        "30s" => ("30대", "35", "단정한 수염", "풍화된 검은 머리"),
        _ => (stage_id, stage_id, "자연 수염", "어깨 길이 자연 머리"),
    };
    AgeStage {
        id: stage_id.to_string(),
        label_ko: label_ko.to_string(),
        apparent_age: apparent_age.to_string(),
        face_from: None,
        beard: beard.to_string(),
        hair: hair.to_string(),
        wardrobe_summary,
        color_hex: color_hex.to_string(),
        forbid: vec!["조선 저고리".to_string(), "철물".to_string(), "유리".to_string()],
    }
}

fn short_speaker_key(id: &str) -> String {
    id.rsplit('_').next().unwrap_or(id).to_string()
}

fn canonical_speaker_id(raw: &str) -> String {
    match raw {
        "noah" => "chr_era1_noah".to_string(),
        "shem" => "chr_era1_shem".to_string(),
        "ham" => "chr_era1_ham".to_string(),
        "japheth" => "chr_era1_japheth".to_string(),
        other => other.to_string(),
    }
}

fn build_voices(story: &DirStory, shots: &[DirShot]) -> Vec<VoiceProfile> {
    let mut speakers: BTreeSet<String> = BTreeSet::new();
    speakers.insert("god".to_string());
    speakers.insert("narrator".to_string());

    for r in &story.reading {
        if r.say.as_deref() != Some("subtitle_only") {
            speakers.insert(canonical_speaker_id(&r.speaker));
        }
    }
    for a in &story.adapted {
        speakers.insert(canonical_speaker_id(&a.speaker));
    }
    for sh in shots {
        if let Some(ref sp) = sh.speaker {
            speakers.insert(canonical_speaker_id(sp));
        }
    }

    let mut out = Vec::new();
    for sp in ["god", "narrator"] {
        if speakers.remove(sp) {
            out.push(make_voice_profile(sp));
        }
    }
    for sp in speakers {
        out.push(make_voice_profile(&sp));
    }
    out
}

fn make_voice_profile(speaker: &str) -> VoiceProfile {
    let (id, engine, preset, speed, effect, f0, tail) = match speaker {
        "god" => (
            "voice_god".to_string(),
            "qwen3-tts",
            "god_baritone_deep".to_string(),
            0.88,
            Some("cathedral_reverb_warm".to_string()),
            92.0,
            980.0,
        ),
        "narrator" => (
            "voice_narrator".to_string(),
            "supertonic",
            "kr_narrator_calm".to_string(),
            1.0,
            None,
            122.0,
            320.0,
        ),
        "chr_era1_noah" => (
            "voice_noah".to_string(),
            "qwen3-tts",
            "noah_elder_warm".to_string(),
            0.94,
            None,
            108.0,
            260.0,
        ),
        "chr_era1_shem" => (
            "voice_shem".to_string(),
            "qwen3-tts",
            "shem_adult_steady".to_string(),
            0.98,
            None,
            132.0,
            220.0,
        ),
        "chr_era1_japheth" => (
            "voice_japheth".to_string(),
            "qwen3-tts",
            "japheth_adult_clear".to_string(),
            1.0,
            None,
            140.0,
            220.0,
        ),
        other => {
            let key = short_speaker_key(other);
            (
                format!("voice_{key}"),
                "qwen3-tts",
                format!("{key}_natural"),
                1.0,
                None,
                130.0,
                240.0,
            )
        }
    };
    VoiceProfile {
        id,
        speaker: speaker.to_string(),
        engine: engine.to_string(),
        preset,
        speed,
        effect,
        f0_target_hz: Some(f0),
        tail_target_ms: Some(tail),
        ref_wav: None,
    }
}

fn build_bgm_cues(story: &DirStory) -> Vec<BgmCue> {
    let Some(raw_bgm) = story.nine_items.bgm.as_deref() else {
        return Vec::new();
    };
    let title_ko = raw_bgm
        .split('(')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_bgm)
        .to_string();

    let mut instruments = Vec::new();
    if raw_bgm.contains("대금") {
        instruments.push("daegeum".to_string());
    }
    if raw_bgm.contains("해금") {
        instruments.push("haegeum".to_string());
    }
    if raw_bgm.contains("현악") {
        instruments.push("strings".to_string());
    }
    if instruments.is_empty() {
        instruments.push("strings".to_string());
    }

    vec![BgmCue {
        id: format!("bgm_{}_main", story.id),
        title_ko,
        instruments,
        file_path: Some(format!("assets/audio/bgm_{}_main.wav", story.id)),
        sha256: None,
        duck_db: -10.5,
        license: "ACE-Step 1.5 local commercial".to_string(),
    }]
}

// ---------------------------------------------------------------------------
// Timeline Builder
// ---------------------------------------------------------------------------

fn build_timeline(
    story: &DirStory,
    scenes: &[DirScene],
    shots: &[DirShot],
    blockings: &[(String, DirBlocking)],
    assets: &AssetBible,
) -> Timeline {
    let scene_map: BTreeMap<&str, &DirScene> =
        scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let shot_map: BTreeMap<&str, &DirShot> =
        shots.iter().map(|s| (s.id.as_str(), s)).collect();
    let reading_map: BTreeMap<&str, &DirReadingItem> =
        story.reading.iter().map(|r| (r.id.as_str(), r)).collect();
    let adapted_map: BTreeMap<&str, &DirAdaptedItem> =
        story.adapted.iter().map(|a| (a.id.as_str(), a)).collect();

    let mut ordered_shot_ids: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for act in &story.acts {
        for sc_id in &act.scenes {
            if let Some(sc) = scene_map.get(sc_id.as_str()) {
                for sh_id in &sc.shots {
                    if shot_map.contains_key(sh_id.as_str()) && seen.insert(sh_id.clone()) {
                        ordered_shot_ids.push(sh_id.clone());
                    }
                }
            }
        }
    }
    for sh in shots {
        if seen.insert(sh.id.clone()) {
            ordered_shot_ids.push(sh.id.clone());
        }
    }

    let (width, height) = blockings
        .iter()
        .flat_map(|(_, b)| b.cameras.iter())
        .find_map(|c| Some((c.width?, c.height?)))
        .unwrap_or((1344, 768));

    let fps = DEFAULT_FPS;
    let mut audio_cues = Vec::new();
    let mut segments = Vec::new();

    for (idx, shot_id) in ordered_shot_ids.iter().enumerate() {
        let shot = shot_map[shot_id.as_str()];
        let duration_frames = shot.frames.max(1);
        let grid = select_latent_grid(shot);
        let render_frames =
            render_frames_with_head_trim(duration_frames, DEFAULT_HEAD_TRIM, grid);

        let mut seg_cue_ids = Vec::new();
        let after_frames = shot.breath.as_ref().map(|b| b.after_frames).unwrap_or(0);
        let max_cue_ms = ((duration_frames as u64) * 1000) / (fps as u64);

        for (line_idx, line) in shot.lines.iter().enumerate() {
            let reading_item_say = line
                .reading
                .as_deref()
                .and_then(|rid| reading_map.get(rid))
                .and_then(|item| item.say.as_deref())
                .map(str::trim);
            let subtitle_only = line.track.as_deref().map(str::trim) == Some("subtitle_only")
                || reading_item_say == Some("subtitle_only");
            let (resolved_speaker, resolved_text, resolved_tts) =
                resolve_line_content(shot, line, &reading_map, &adapted_map);
            let Some(text) = resolved_text else {
                continue;
            };

            let at_f = line
                .at_frame
                .or_else(|| shot.breath.as_ref().map(|b| b.before_frames))
                .unwrap_or(0)
                .min(duration_frames.saturating_sub(1));
            let end_f = duration_frames
                .saturating_sub(after_frames)
                .max(at_f.saturating_add(1))
                .min(duration_frames);

            let start_ms = frames_to_ms(at_f, fps).min(max_cue_ms.saturating_sub(1));
            let end_ms = frames_to_ms(end_f, fps)
                .min(max_cue_ms)
                .max(start_ms.saturating_add(1).min(max_cue_ms));
            let cue_dur_ms = end_ms.saturating_sub(start_ms);

            let cue_id = format!("cue_{}_{:02}", shot.id.replace('.', "_"), line_idx + 1);
            audio_cues.push(AudioCue {
                id: cue_id.clone(),
                speaker: canonical_speaker_id(&resolved_speaker),
                text,
                tts_text: if subtitle_only { None } else { resolved_tts },
                wav_path: if subtitle_only { None } else { Some(format!("assets/audio/lines/{cue_id}.wav")) },
                start_ms,
                end_ms,
                speech_spans_ms: vec![[0, cue_dur_ms]],
                silence_clamped: true,
                fade_ms: 120,
            });
            seg_cue_ids.push(cue_id);
        }

        let mut character_ids = Vec::new();
        for p in &shot.people {
            if !character_ids.contains(&p.character_id) {
                character_ids.push(p.character_id.clone());
            }
        }

        let active_views =
            route_shot_views(shot, scene_map.get(shot.scene.as_str()).copied(), blockings);
        let seg_id = format!("seg_{}", shot.id.replace('.', "_"));

        segments.push(MicroSegment {
            id: seg_id.clone(),
            scene_id: shot.scene.clone(),
            shot_id: shot.id.clone(),
            order: idx as u32,
            start_frame: 0,
            duration_frames,
            render_frames,
            head_trim_frames: DEFAULT_HEAD_TRIM,
            grid,
            audio_cue_ids: seg_cue_ids,
            character_ids,
            active_views,
            color_space: ColorSpace::Bt709,
            png_ledger_dir: Some(format!("ledger/{seg_id}")),
            png_ledger: Vec::new(),
            must_review: shot.must_review,
            status: SegmentStatus::Planned,
            repairs: Vec::new(),
        });
    }

    let mut timeline = Timeline {
        schema: SCHEMA_TIMELINE.to_string(),
        id: format!("tl_{}", story.id),
        fps,
        width,
        height,
        color_space: ColorSpace::Bt709,
        audio_cues,
        segments,
        bgm_cue_id: assets.bgm_cues.first().map(|b| b.id.clone()),
    };

    let _ = ripple_sync(&mut timeline);
    timeline
}

fn select_latent_grid(shot: &DirShot) -> LatentGrid {
    let mode_l = shot.mode.as_deref().unwrap_or("").to_ascii_lowercase();
    let finish_l = shot
        .finish_kind
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    if mode_l.contains("wan") || finish_l.contains("wan") {
        LatentGrid::Wan
    } else {
        LatentGrid::H3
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

fn route_shot_views(
    shot: &DirShot,
    scene: Option<&DirScene>,
    blockings: &[(String, DirBlocking)],
) -> Vec<CanonicalAngle> {
    let preferred_file = scene
        .and_then(|sc| sc.blocking.as_deref())
        .and_then(|rel| Path::new(rel).file_name())
        .and_then(|s| s.to_str());

    let mut ordered_blockings: Vec<&DirBlocking> = Vec::new();
    if let Some(pref) = preferred_file {
        for (name, blk) in blockings {
            if name == pref {
                ordered_blockings.push(blk);
            }
        }
    }
    for (name, blk) in blockings {
        if preferred_file != Some(name.as_str()) {
            ordered_blockings.push(blk);
        }
    }

    for blk in ordered_blockings {
        let cam = blk.cameras.iter().find(|c| {
            c.shot.as_deref() == Some(shot.id.as_str())
                || (shot.camera.is_some() && Some(c.id.as_str()) == shot.camera.as_deref())
        });
        let Some(cam) = cam else {
            continue;
        };

        let matching_people: Vec<&DirBlockingPerson> = blk
            .people
            .iter()
            .filter(|p| p.shots.iter().any(|s| s == &shot.id))
            .collect();

        if matching_people.is_empty() {
            continue;
        }

        let mut views = Vec::new();
        for person in matching_people {
            if let (Some(pos), Some(yaw)) = (person.pos_m, person.yaw_deg) {
                let decision = route_camera_by_yaw(pos, yaw, cam.pos_m);
                for ang in decision.selected_angles() {
                    if !views.contains(&ang) {
                        views.push(ang);
                    }
                }
            }
        }
        if !views.is_empty() {
            return views;
        }
    }

    vec![CanonicalAngle::Front0]
}
