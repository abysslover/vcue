use std::collections::BTreeMap;
use vcue_model::*;
use vcue_text::*;

fn sample_bible() -> BibleDoc {
    let mut ch9 = BTreeMap::new();
    ch9.insert(
        "1".to_string(),
        "하나님이 노아와 그 아들들에게 복을 주시며 그들에게 이르시되 생육하고 번성하여 땅에 충만하라".to_string(),
    );
    ch9.insert(
        "24".to_string(),
        "노아가 술이 깨어 그 1)작은 아들이 자기에게 행한 일을 알고 \n\n둘째".to_string(),
    );
    let mut chapters = BTreeMap::new();
    chapters.insert("9".to_string(), ch9);
    BibleDoc {
        translation: "KRV-1961".to_string(),
        books: vec![BibleBook {
            id: "GEN".to_string(),
            name: "Genesis".to_string(),
            chapters,
        }],
    }
}

fn sample_footnotes() -> FootnotesConfig {
    FootnotesConfig {
        schema: SCHEMA_FOOTNOTES.to_string(),
        translation: "KRV-1961".to_string(),
        rules: vec![FootnoteRule {
            book: "GEN".to_string(),
            chapter: 9,
            verse: 24,
            marker: "1)".to_string(),
            text: "둘째".to_string(),
            position: FootnotePosition::Suffix,
            note: None,
        }],
    }
}

fn sample_pronounce() -> PronounceConfig {
    PronounceConfig {
        schema: SCHEMA_PRONOUNCE.to_string(),
        language: "ko".to_string(),
        entries: vec![PronounceEntry {
            from: "기는".to_string(),
            to: "기이는".to_string(),
            verified_in: "GEN_08 S15".to_string(),
            why: "elongation".to_string(),
        }],
    }
}

#[test]
fn explicit_footnote_stripping_preserves_unlisted_verses() {
    let doc = sample_bible();
    let fn_cfg = sample_footnotes();
    let v24 = doc.chapter_verses("GEN", 9).unwrap()[&24].clone();
    assert_eq!(
        strip_verse_footnotes("GEN", 9, 24, &v24, &fn_cfg),
        "노아가 술이 깨어 그 작은 아들이 자기에게 행한 일을 알고"
    );
    assert!(scan_remaining_markers(&doc, "GEN", 9, 9, &fn_cfg)
        .unwrap()
        .is_empty());

    let empty = FootnotesConfig {
        schema: SCHEMA_FOOTNOTES.to_string(),
        translation: "KRV-1961".to_string(),
        rules: vec![],
    };
    assert_eq!(strip_verse_footnotes("GEN", 9, 24, &v24, &empty), v24);
    assert_eq!(scan_remaining_markers(&doc, "GEN", 9, 9, &empty).unwrap().len(), 1);
}

#[test]
fn tts_three_rule_and_era1_lint() {
    let pr = sample_pronounce();
    let ok = apply_tts_changes(
        "땅에 기는 모든것과",
        &[
            TtsChange {
                kind: TtsChangeKind::Pronounce,
                from: Some("기는".to_string()),
                to: Some("기이는".to_string()),
                after: None,
                why: "GEN_08".to_string(),
            },
            TtsChange {
                kind: TtsChangeKind::Comma,
                from: None,
                to: None,
                after: Some("모든것과".to_string()),
                why: "breath".to_string(),
            },
        ],
        &pr,
    )
    .expect("valid tts_changes");
    assert_eq!(ok, "땅에 기이는 모든것과,");

    let bad = apply_tts_changes(
        "땅에 기는 모든것과",
        &[TtsChange {
            kind: TtsChangeKind::Pronounce,
            from: Some("땅에".to_string()),
            to: Some("땅애".to_string()),
            after: None,
            why: "unlisted".to_string(),
        }],
        &pr,
    );
    assert!(bad.is_err());

    assert!(check_era1_text("reed-covered pit house with reed roof", true).is_empty());
    assert!(!check_era1_text("조선 초가 저고리 유리", false).is_empty());
    assert!(!check_era1_text("Zero nudity and no iron", true).is_empty());
}

#[test]
fn story_check_passes_valid_and_catches_god_on_narration_and_order() {
    let doc = sample_bible();
    let fn_cfg = sample_footnotes();
    let pr = sample_pronounce();

    let story = StoryDoc {
        schema: SCHEMA_STORY.to_string(),
        id: "gen_09".to_string(),
        book: "GEN".to_string(),
        chapter: 9,
        title_ko: "무지개 언약".to_string(),
        era_ko: "신석기 후기 한국".to_string(),
        en_overrides: vec![],
        reading: vec![
            ReadingItem {
                id: "9:1a".to_string(),
                verse: "9:1".to_string(),
                speaker: "narrator".to_string(),
                text: "하나님이 노아와 그 아들들에게 복을 주시며 그들에게 이르시되".to_string(),
                text_en: "God blessed Noah and his sons,".to_string(),
                say: SayMode::Voice,
                subtitle_only_because: None,
                tts_text: None,
                tts_changes: vec![],
            },
            ReadingItem {
                id: "9:1b".to_string(),
                verse: "9:1".to_string(),
                speaker: "god".to_string(),
                text: "생육하고 번성하여 땅에 충만하라".to_string(),
                text_en: "Be fruitful and multiply.".to_string(),
                say: SayMode::Voice,
                subtitle_only_because: None,
                tts_text: None,
                tts_changes: vec![],
            },
            ReadingItem {
                id: "9:24".to_string(),
                verse: "9:24".to_string(),
                speaker: "narrator".to_string(),
                text: "노아가 술이 깨어 그 작은 아들이 자기에게 행한 일을 알고".to_string(),
                text_en: "Noah awoke from his wine.".to_string(),
                say: SayMode::Voice,
                subtitle_only_because: None,
                tts_text: None,
                tts_changes: vec![],
            },
        ],
        adapted: vec![AdaptedItem {
            id: "ad1".to_string(),
            shot_id: "a4_02a".to_string(),
            speaker: "shem".to_string(),
            text: "야벳, 이 옷을 함께 드세.".to_string(),
            text_en: "Japheth, lift this garment with me.".to_string(),
            tag: "[각색]".to_string(),
            why: "short action cue".to_string(),
        }],
    };
    assert!(check_story(&story, &doc, None, &fn_cfg, &pr).is_ok());

    let mut bad = story.clone();
    bad.reading[0].speaker = "god".to_string();
    let rep = check_story(&bad, &doc, None, &fn_cfg, &pr);
    assert!(rep.findings.iter().any(|f| f.rule == "T005"));
}
