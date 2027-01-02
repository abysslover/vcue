pub mod assets;
pub mod cluster;
pub mod cluster_transport;
pub mod io;
pub mod story;
pub mod timeline;
pub mod v4;
pub mod v4_bgm;
pub mod v4_blocking;
pub mod v4_display;
pub mod v4_history;
pub mod v4_impact;
mod v4_impact_check;
pub mod v4_objects;
pub mod v4_parts;
pub mod v4_remarks;
pub mod v4_tiers;

pub use assets::*;
pub use cluster::*;
pub use cluster_transport::{
    ClusterTransportConfig, ClusterTransportKind, ComputeNodeWithTransport, GpuSlotProfile,
};
pub use io::{
    load_json, save_json_atomic, save_json_atomic_no_fsync, save_json_versioned, sha256_bytes,
    sha256_file, sha256_file_cancellable, SaveReport,
};
pub use story::*;
pub use timeline::*;
pub use v4::{
    effective_part_label, effective_shot_part_label, is_mock_asset_path, part_label_matches,
    BgmCandidate, BgmDip, BgmMixConfig, BgmRegion, Chapter, ComputedShotSpan, FileRef, FourViews,
    KeyframeCandidate, Line, ProjectV4, Recipe, Repair, RepairAfter, RoleBoundInput, ScriptEntry,
    Sheet, Shot, ShotAnchor, ShotLineRef, Take, TakeOrigin, FIRST_FRAME_NONE_SENTINEL,
    PROJECT_V4_FILENAME, SCHEMA_PROJECT_V4,
};
pub use v4_blocking::*;
pub use v4_display::*;
pub use v4_history::*;
pub use v4_impact::*;
pub use v4_objects::{
    ObjectAsset, ObjectCategory, ObjectGenRequest, ObjectGenStatus, ObjectRefImage,
};
pub use v4_remarks::{
    RemarkAbout, RemarkContext, RemarkEntry, RemarkStatus, RemarkTakeRef, RemarksFile,
    RemarksStore, REMARKS_V1_FILENAME, SCHEMA_REMARKS_V1,
};
pub use v4_tiers::*;

pub const SCHEMA_ASSETS: &str = "vcue.assets/v1";
pub const SCHEMA_TIMELINE: &str = "vcue.timeline/v1";
pub const SCHEMA_CLUSTER: &str = "vcue.cluster/v1";
pub const SCHEMA_STORY: &str = "vcue.story/v1";
pub const SCHEMA_FOOTNOTES: &str = "vcue.footnotes/v1";
pub const SCHEMA_PRONOUNCE: &str = "vcue.pronounce/v1";

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("IO error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON parse error at {path}: {source}")]
    JsonRead {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("JSON serialize error: {0}")]
    JsonWrite(#[from] serde_json::Error),
    #[error("Validation error: {0}")]
    Validation(String),
}

pub type ModelResult<T> = Result<T, ModelError>;

/// Returns true if `s` contains the forbidden middle dot U+00B7.
pub fn contains_middle_dot(s: &str) -> bool {
    s.contains('\u{00B7}')
}
