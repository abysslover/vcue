//! Canonical recurring/hero object assets (`ProjectV4.objects`) for buildings,
//! garments/cloth forms, props, sacred items, and natural landmarks.

use crate::{contains_middle_dot, ModelError};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Semantic category for canonical `ObjectAsset` entries.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ObjectCategory {
    Building,
    GarmentCloth,
    #[default]
    Prop,
    Sacred,
    Nature,
}

impl ObjectCategory {
    pub const ALL: [ObjectCategory; 5] = [
        ObjectCategory::Building,
        ObjectCategory::GarmentCloth,
        ObjectCategory::Prop,
        ObjectCategory::Sacred,
        ObjectCategory::Nature,
    ];

    /// Canonical snake_case identifier.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::GarmentCloth => "garment_cloth",
            Self::Prop => "prop",
            Self::Sacred => "sacred",
            Self::Nature => "nature",
        }
    }

    /// Parses a category string lossily, defaulting unknown input to `Prop`.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "building" | "arch" | "architecture" | "structure" | "hut" => Self::Building,
            "garment_cloth" | "garment" | "cloth" | "cloak" | "clothing" | "fabric" => {
                Self::GarmentCloth
            }
            "sacred" | "holy" | "relic" | "altar" => Self::Sacred,
            "nature" | "plant" | "tree" | "natural" => Self::Nature,
            _ => Self::Prop,
        }
    }

    /// Compact numeric code used by UI actions (`0..=4`).
    pub fn code(&self) -> u8 {
        match self {
            Self::Building => 0,
            Self::GarmentCloth => 1,
            Self::Prop => 2,
            Self::Sacred => 3,
            Self::Nature => 4,
        }
    }

    /// Converts a numeric code (`0..=4`) back to `ObjectCategory`, defaulting to `Prop`.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::Building,
            1 => Self::GarmentCloth,
            2 => Self::Prop,
            3 => Self::Sacred,
            4 => Self::Nature,
            _ => Self::Prop,
        }
    }

    /// Cycles to the next category in canonical UI order.
    pub fn next(&self) -> Self {
        Self::from_code((self.code() + 1) % (Self::ALL.len() as u8))
    }

    /// Localization key for category chips and badges.
    pub fn label_key(&self) -> &'static str {
        match self {
            Self::Building => "objects.cat.building",
            Self::GarmentCloth => "objects.cat.garment_cloth",
            Self::Prop => "objects.cat.prop",
            Self::Sacred => "objects.cat.sacred",
            Self::Nature => "objects.cat.nature",
        }
    }
}

impl fmt::Display for ObjectCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Verified reference master image attached to an `ObjectAsset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRefImage {
    pub id: String,
    pub label: String,
    pub path: String,
    pub sha256: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// Lifecycle status of a structured object reference generation request.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ObjectGenStatus {
    #[default]
    Pending,
    EmittedJob,
    DispatchedLico,
    Done,
    Failed,
}

impl ObjectGenStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::EmittedJob => "emitted_job",
            Self::DispatchedLico => "dispatched_lico",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for ObjectGenStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured image generation request recorded on an `ObjectAsset`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectGenRequest {
    pub id: String,
    pub created_at: String,
    pub provider: String,
    pub profile: String,
    pub prompt: String,
    pub resolution: String,
    #[serde(default)]
    pub status: ObjectGenStatus,
    #[serde(default)]
    pub lico_session: Option<String>,
    #[serde(default)]
    pub job_path: Option<String>,
    #[serde(default)]
    pub notes: String,
}

/// Canonical object asset (building, garment/cloth form, prop, sacred relic, or nature item).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectAsset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub category: ObjectCategory,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub state_variants: Vec<String>,
    #[serde(default)]
    pub reference_images: Vec<ObjectRefImage>,
    #[serde(default)]
    pub linked_set_id: Option<String>,
    #[serde(default)]
    pub shot_ids: Vec<String>,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub requests: Vec<ObjectGenRequest>,
}

impl ObjectAsset {
    /// Returns the first reference master image, if any.
    pub fn primary_ref(&self) -> Option<&ObjectRefImage> {
        self.reference_images.first()
    }

    /// Validates required fields and forbids the disallowed middle dot (`U+00B7`).
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.id.trim().is_empty() {
            return Err(ModelError::Validation(
                "object.id must not be empty".to_string(),
            ));
        }
        if self.name.trim().is_empty() {
            return Err(ModelError::Validation(format!(
                "object '{}' name must not be empty",
                self.id
            )));
        }
        for (field, text) in [
            ("id", self.id.as_str()),
            ("name", self.name.as_str()),
            ("description", self.description.as_str()),
            ("prompt", self.prompt.as_str()),
        ] {
            if contains_middle_dot(text) {
                return Err(ModelError::Validation(format!(
                    "object '{}' field '{field}' must not contain U+00B7",
                    self.id
                )));
            }
        }
        for r in &self.reference_images {
            if r.id.trim().is_empty() || r.path.trim().is_empty() {
                return Err(ModelError::Validation(format!(
                    "object '{}' reference image requires non-empty id and path",
                    self.id
                )));
            }
            if contains_middle_dot(&r.label) || contains_middle_dot(&r.notes) {
                return Err(ModelError::Validation(format!(
                    "object '{}' reference '{}' must not contain U+00B7",
                    self.id, r.id
                )));
            }
        }
        for req in &self.requests {
            if req.id.trim().is_empty() || req.provider.trim().is_empty() {
                return Err(ModelError::Validation(format!(
                    "object '{}' request requires non-empty id and provider",
                    self.id
                )));
            }
            if contains_middle_dot(&req.prompt) || contains_middle_dot(&req.notes) {
                return Err(ModelError::Validation(format!(
                    "object '{}' request '{}' must not contain U+00B7",
                    self.id, req.id
                )));
            }
        }
        Ok(())
    }
}
