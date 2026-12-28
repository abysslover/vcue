//! Public lightweight view/state value types for `WorkbenchState` (split from `state.rs`
//! to keep every Rust source file well under the 800-line limit).

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkbenchTab {
    Chapter = 0,
    Characters = 1,
    Sound = 2,
    Video = 3,
    Export = 4,
}

impl WorkbenchTab {
    pub const ALL: [WorkbenchTab; 5] = [
        WorkbenchTab::Chapter,
        WorkbenchTab::Characters,
        WorkbenchTab::Sound,
        WorkbenchTab::Video,
        WorkbenchTab::Export,
    ];

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Chapter,
            1 => Self::Characters,
            2 => Self::Sound,
            3 => Self::Video,
            _ => Self::Export,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chapter => "1. Plan",
            Self::Characters => "2. Characters",
            Self::Sound => "3. Audio",
            Self::Video => "4. Video",
            Self::Export => "5. Export",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Chapter => "header.tab.plan",
            Self::Characters => "header.tab.characters",
            Self::Sound => "header.tab.audio",
            Self::Video => "header.tab.video",
            Self::Export => "header.tab.export",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeamLoopMode {
    None,
    Before { start: u32, end: u32 },
    After { start: u32, end: u32 },
}

#[derive(Clone, Debug)]
pub struct ClusterJobView {
    pub id: String,
    pub node_id: String,
    pub gpu_index: u32,
    pub kind: String,
    pub segment_id: String,
    pub state: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LineAudioPreview {
    pub has_real_wav: bool,
    pub duration_sec: f64,
    pub peaks: Vec<f32>,
    pub silence_floor_ok: bool,
    pub peak_dbfs: f64,
    pub lufs: f64,
}

impl LineAudioPreview {
    pub fn missing() -> Self {
        Self {
            has_real_wav: false,
            duration_sec: 0.0,
            peaks: Vec::new(),
            silence_floor_ok: false,
            peak_dbfs: -120.0,
            lufs: -70.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportSummary {
    pub output_mp4: PathBuf,
    pub audio_mix_wav: Option<PathBuf>,
    pub probed_frames: u32,
    pub expected_frames: u32,
    pub voice_count: usize,
    pub bgm_count: usize,
    pub verified_ok: bool,
}
