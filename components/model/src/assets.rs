use serde::{Deserialize, Serialize};

/// Canonical 4-view turnaround angles (`0`, `-90`, `+90`, `180` degrees).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CanonicalAngle {
    #[serde(rename = "0")]
    Front0,
    #[serde(rename = "-90")]
    LeftNeg90,
    #[serde(rename = "+90")]
    RightPos90,
    #[serde(rename = "180")]
    Back180,
}

impl CanonicalAngle {
    pub const ALL: [CanonicalAngle; 4] = [
        CanonicalAngle::Front0,
        CanonicalAngle::LeftNeg90,
        CanonicalAngle::RightPos90,
        CanonicalAngle::Back180,
    ];

    pub fn as_deg(self) -> f32 {
        match self {
            CanonicalAngle::Front0 => 0.0,
            CanonicalAngle::LeftNeg90 => -90.0,
            CanonicalAngle::RightPos90 => 90.0,
            CanonicalAngle::Back180 => 180.0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CanonicalAngle::Front0 => "0",
            CanonicalAngle::LeftNeg90 => "-90",
            CanonicalAngle::RightPos90 => "+90",
            CanonicalAngle::Back180 => "180",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSheetRef {
    pub angle: CanonicalAngle,
    pub image_path: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgeStage {
    pub id: String,
    pub label_ko: String,
    pub apparent_age: String,
    #[serde(default)]
    pub face_from: Option<String>,
    pub beard: String,
    pub hair: String,
    pub wardrobe_summary: String,
    pub color_hex: String,
    #[serde(default)]
    pub forbid: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceProfile {
    pub id: String,
    pub speaker: String,
    pub engine: String,
    pub preset: String,
    pub speed: f32,
    #[serde(default)]
    pub effect: Option<String>,
    #[serde(default)]
    pub f0_target_hz: Option<f64>,
    #[serde(default)]
    pub tail_target_ms: Option<f64>,
    #[serde(default)]
    pub ref_wav: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgmCue {
    pub id: String,
    pub title_ko: String,
    #[serde(default)]
    pub instruments: Vec<String>,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    pub duck_db: f32,
    pub license: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterAsset {
    pub id: String,
    pub name_ko: String,
    pub name_en: String,
    pub height_cm: f32,
    pub face_height_m: f32,
    pub shoulder_width_m: f32,
    pub color_rgb: [u8; 3],
    #[serde(default)]
    pub views: Vec<ViewSheetRef>,
    #[serde(default)]
    pub stages: Vec<AgeStage>,
    #[serde(default)]
    pub voice_profile_id: Option<String>,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default)]
    pub forbid: Vec<String>,
}

impl CharacterAsset {
    pub fn view(&self, angle: CanonicalAngle) -> Option<&ViewSheetRef> {
        self.views.iter().find(|v| v.angle == angle)
    }

    pub fn stage(&self, id: &str) -> Option<&AgeStage> {
        self.stages.iter().find(|s| s.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropAsset {
    pub id: String,
    pub label_ko: String,
    pub size_m: [f32; 3],
    pub material: String,
    pub basis: String,
    #[serde(default)]
    pub forbid: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaceAsset {
    pub id: String,
    pub label_ko: String,
    pub era: String,
    pub origin: String,
    #[serde(default)]
    pub forbid: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenesisDraftMeta {
    pub book: String,
    pub chapter: u32,
    pub title_ko: String,
    pub era_ko: String,
    pub canon_ko: String,
    pub canon_en: String,
    #[serde(default)]
    pub v3_source: Option<String>,
}

/// Canon Asset Bible stored in `vcue_assets.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetBible {
    pub schema: String,
    pub id: String,
    pub meta: GenesisDraftMeta,
    #[serde(default)]
    pub characters: Vec<CharacterAsset>,
    #[serde(default)]
    pub props: Vec<PropAsset>,
    #[serde(default)]
    pub places: Vec<PlaceAsset>,
    #[serde(default)]
    pub voices: Vec<VoiceProfile>,
    #[serde(default)]
    pub bgm_cues: Vec<BgmCue>,
}

impl AssetBible {
    pub fn character(&self, id: &str) -> Option<&CharacterAsset> {
        self.characters.iter().find(|c| c.id == id)
    }

    pub fn voice(&self, id: &str) -> Option<&VoiceProfile> {
        self.voices.iter().find(|v| v.id == id)
    }

    pub fn bgm(&self, id: &str) -> Option<&BgmCue> {
        self.bgm_cues.iter().find(|b| b.id == id)
    }
}
