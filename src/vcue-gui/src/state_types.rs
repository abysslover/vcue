//! Public lightweight view/state value types for `WorkbenchState` (split from `state.rs`
//! to keep every Rust source file well under the 800-line limit).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};
use vcue_block::SpatialEvalReport;
use vcue_core::{BlenderDiscoveryInfo, ChapterWaveformSummary, LicoSessionCatalog};
use vcue_gui_primitives::controls::TextInputTarget;
use vcue_model::{ProjectV4, RemarkAbout, RemarkEntry, RemarkTakeRef};
use vcue_splice::RgbFrame;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkbenchTab {
    Main = 0,
    Chapter = 1,
    Characters = 2,
    Objects = 3,
    Blocking = 4,
    Sound = 5,
    Video = 6,
    Export = 7,
}

impl WorkbenchTab {
    pub const ALL: [WorkbenchTab; 8] = [
        WorkbenchTab::Main,
        WorkbenchTab::Chapter,
        WorkbenchTab::Characters,
        WorkbenchTab::Objects,
        WorkbenchTab::Blocking,
        WorkbenchTab::Sound,
        WorkbenchTab::Video,
        WorkbenchTab::Export,
    ];

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Main,
            1 => Self::Chapter,
            2 => Self::Characters,
            3 => Self::Objects,
            4 => Self::Blocking,
            5 => Self::Sound,
            6 => Self::Video,
            _ => Self::Export,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Main => "0. Watch",
            Self::Chapter => "1. Plan",
            Self::Characters => "2. Characters",
            Self::Objects => "3. Objects",
            Self::Blocking => "4. Blocking",
            Self::Sound => "5. Audio",
            Self::Video => "6. Video",
            Self::Export => "7. Export",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Main => "header.tab.watch",
            Self::Chapter => "header.tab.plan",
            Self::Characters => "header.tab.characters",
            Self::Objects => "header.tab.objects",
            Self::Blocking => "header.tab.blocking",
            Self::Sound => "header.tab.web_audio",
            Self::Video => "header.tab.web_video",
            Self::Export => "header.tab.web_export",
        }
    }
}

/// UI state and cached spatial evaluation for Tab 4 (`4. Blocking`).
#[derive(Clone, Debug)]
pub struct BlockingUiState {
    pub edit_end: bool,
    pub selected_char: usize,
    /// `0` = character(`selected_char`), `1` = camera, `2` = camera look-at target.
    pub selected_handle_kind: u8,
    pub dragging: bool,
    pub drag_undo_pushed: bool,
    pub shot_scroll: usize,
    pub blender_bin_input: String,
    pub blender_probed: bool,
    pub blender_info: BlenderDiscoveryInfo,
    pub eval_cache: SpatialEvalReport,
    pub all_evals: Vec<SpatialEvalReport>,
    pub active_set_ref_set_id: Option<String>,
    pub selected_set_ref_idx: usize,
    pub set_ref_lightbox: Option<(String, usize)>,
    pub set_ref_lightbox_frame: Option<((String, usize), RgbFrame)>,
    pub set_ref_thumb_cache: BTreeMap<(String, String), Option<RgbFrame>>,
}

impl BlockingUiState {
    pub fn new(configured_blender: Option<&str>) -> Self {
        let cfg = configured_blender
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        Self {
            edit_end: false,
            selected_char: 0,
            selected_handle_kind: 0,
            dragging: false,
            drag_undo_pushed: false,
            shot_scroll: 0,
            blender_bin_input: cfg.clone().unwrap_or_default(),
            blender_probed: false,
            blender_info: BlenderDiscoveryInfo {
                found: false,
                path: None,
                version: None,
                configured: cfg,
            },
            eval_cache: SpatialEvalReport {
                all_passed: true,
                checks: Vec::new(),
                routed_views: Vec::new(),
                prompt_spatial_hint: String::new(),
            },
            all_evals: Vec::new(),
            active_set_ref_set_id: None,
            selected_set_ref_idx: 0,
            set_ref_lightbox: None,
            set_ref_lightbox_frame: None,
            set_ref_thumb_cache: BTreeMap::new(),
        }
    }

    pub fn reset_set_ref_viewer(&mut self) {
        self.active_set_ref_set_id = None;
        self.selected_set_ref_idx = 0;
        self.set_ref_lightbox = None;
        self.set_ref_lightbox_frame = None;
        self.set_ref_thumb_cache.clear();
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

/// UI helper state for V-BGM3 candidate player & chapter voice+BGM strip preview.
#[derive(Clone, Debug, Default)]
pub struct BgmUiState {
    pub candidate_scroll: usize,
    pub is_chapter_mix: bool,
    pub preview_label: String,
    pub chapter_mix_input_key: Option<String>,
    pub chapter_mix_track_key: Option<(bool, i32, bool, i32)>,
    pub chapter_mix_path: Option<PathBuf>,
}

/// UI state for V8 Always-Visible Remarks dock bar and V14/V16 Bulletin Board drawer.
#[derive(Clone, Debug, Default)]
pub struct RemarksUiState {
    pub input_text: String,
    pub referenced_takes: Vec<RemarkTakeRef>,
    pub selected_about: RemarkAbout,
    pub lico_session: Option<String>,
    pub lico_session_input: String,
    pub lico_session_notice: Option<String>,
    pub lico_session_error: bool,
    pub show_lico_picker: bool,
    pub lico_sessions_loading: bool,
    pub lico_sessions_catalog: Option<LicoSessionCatalog>,
    pub lico_picker_scroll: usize,
    pub show_drawer: bool,
    pub scroll: usize,
    pub board_filter: u8,
    pub board_page: usize,
    pub expanded_remark: Option<usize>,
    pub prior_frame_cache: Option<(String, RgbFrame)>,
    pub items: Vec<RemarkEntry>,
}

impl RemarksUiState {
    pub fn reset_for_workspace(&mut self) {
        self.input_text.clear();
        self.referenced_takes.clear();
        self.selected_about = RemarkAbout::Video;
        self.lico_session = None;
        self.lico_session_input.clear();
        self.lico_session_notice = None;
        self.lico_session_error = false;
        self.show_lico_picker = false;
        self.lico_sessions_loading = false;
        self.lico_sessions_catalog = None;
        self.lico_picker_scroll = 0;
        self.show_drawer = false;
        self.scroll = 0;
        self.board_filter = 0;
        self.board_page = 0;
        self.expanded_remark = None;
        self.prior_frame_cache = None;
        self.items.clear();
    }
}

/// Disk file fingerprint `(mtime, byte_len, inode_or_zero)` for external hot-reload detection.
pub(crate) type DiskFileStamp = (SystemTime, u64, u64);

/// Layout metrics of the most recently painted multiline text input (for visual wrapped-line moves).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextMultilineMetrics {
    pub target: TextInputTarget,
    pub max_w: f32,
    pub bold: bool,
    pub size_pct: u16,
    pub scale: f32,
    pub font_px: f32,
}

/// Shared UTF-8 byte-offset cursor, selection anchor, visual wrap affinity/X, IME commit dedup,
/// per-focus text undo/redo stack, and fallback clipboard for all 10 `TextInputTarget` fields.
#[derive(Clone, Debug, Default)]
pub struct TextCursorState {
    pub target: Option<TextInputTarget>,
    /// Entity ID (`shot_id` / `line_id` / `sheet_id`) bound when editing began so playback or
    /// selection changes never redirect keystrokes or `TextUndo`/`TextRedo` onto another item.
    pub entity_id: Option<String>,
    pub byte_pos: usize,
    pub anchor: Option<usize>,
    pub affinity_before: bool,
    pub preferred_col: Option<usize>,
    pub preferred_x: Option<f32>,
    pub internal_clipboard: String,
    pub(crate) suppressed_ime_commit: Option<(String, Instant)>,
    pub(crate) suppressed_ime_pending_blur_refresh: bool,
    pub(crate) text_undo: Vec<(String, usize, Option<usize>)>,
    pub(crate) text_redo: Vec<(String, usize, Option<usize>)>,
    pub(crate) last_multiline_metrics: std::cell::Cell<Option<TextMultilineMetrics>>,
}

impl TextCursorState {
    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    pub(crate) fn clear_suppressed_ime_commit(&mut self) {
        self.suppressed_ime_commit = None;
        self.suppressed_ime_pending_blur_refresh = false;
    }

    pub fn reset_active(&mut self) {
        self.target = None;
        self.entity_id = None;
        self.byte_pos = 0;
        self.anchor = None;
        self.affinity_before = false;
        self.preferred_col = None;
        self.preferred_x = None;
        self.text_undo.clear();
        self.text_redo.clear();
    }
}

/// UI state and bounded caches for V0 Unified Main Screen (`0. Watch / 보기`).
#[derive(Clone, Debug, Default)]
pub struct V0MainState {
    pub script_scroll: usize,
    pub last_manual_scroll: Option<Instant>,
    pub last_auto_shot_id: Option<String>,
    pub waveform_cache_gen: Option<u64>,
    pub waveform: ChapterWaveformSummary,
    pub fallback_blocking_shot_id: Option<String>,
    pub fallback_blocking_frame: Option<RgbFrame>,
    pub chapter_audio_loaded: bool,
    pub(crate) chapter_audio_checked_gen: u64,
    pub voice_muted: bool,
    pub voice_gain_db: i32,
    pub music_muted: bool,
    pub music_gain_db: i32,
    pub(crate) project_disk_stamp: Option<DiskFileStamp>,
    pub(crate) remarks_disk_stamp: Option<DiskFileStamp>,
    pub(crate) last_watch_poll: Option<Instant>,
    pub(crate) last_saved_project_sha: Option<String>,
    pub(crate) last_saved_project_snapshot: Option<ProjectV4>,
    pub(crate) last_persisted_watch_pos: Option<(Option<String>, u32)>,
    pub(crate) disk_save_error: Option<String>,
    pub sheet_list_scroll: usize,
    pub sheet_list_max_scroll: std::cell::Cell<usize>,
    pub sheet_list_visible_slots: std::cell::Cell<usize>,
    pub sheet_list_effective_scroll: std::cell::Cell<usize>,
    pub sheet_list_reveal_selected: std::cell::Cell<bool>,
    pub plan_visible_slots: std::cell::Cell<usize>,
    pub plan_effective_scroll: std::cell::Cell<usize>,
    pub plan_reveal_selected: std::cell::Cell<bool>,
    pub sheet_lightbox: Option<(usize, usize)>,
    pub lightbox_frame: Option<((usize, usize), RgbFrame)>,
    pub show_shot_chars: bool,
    pub video_expanded: bool,
    pub last_video_viewport_rect: std::cell::Cell<Option<vcue_gui_primitives::controls::Rect>>,
    pub review_jump_visible: std::cell::Cell<Option<bool>>,
    pub expanded_notice_rendered: std::cell::Cell<bool>,
    pub last_audio_error: Option<String>,
    pub startup_loading: bool,
    pub async_io_enabled: bool,
    pub cached_large_ws: Option<bool>,
    /// Optional initial tab requested at cold launch (`--tab <idx>`), applied once async load completes.
    pub initial_launch_tab: Option<WorkbenchTab>,
    /// Latest mouse pointer position `(x, y)` in window pixels for Watch voice clip tooltips.
    pub hover_pos: Option<(f32, f32)>,
    /// Last painted Watch voice lane bounding box for low-overhead hover redraw gating.
    pub voice_lane_rect: std::cell::Cell<Option<vcue_gui_primitives::controls::Rect>>,
}

impl V0MainState {
    pub fn reset_for_workspace(&mut self) {
        self.script_scroll = 0;
        self.last_manual_scroll = None;
        self.last_auto_shot_id = None;
        self.waveform_cache_gen = None;
        self.waveform = ChapterWaveformSummary::default();
        self.fallback_blocking_shot_id = None;
        self.fallback_blocking_frame = None;
        self.chapter_audio_loaded = false;
        self.chapter_audio_checked_gen = 0;
        self.voice_muted = false;
        self.voice_gain_db = 0;
        self.music_muted = false;
        self.music_gain_db = 0;
        self.project_disk_stamp = None;
        self.remarks_disk_stamp = None;
        self.last_watch_poll = None;
        self.last_saved_project_sha = None;
        self.last_saved_project_snapshot = None;
        self.last_persisted_watch_pos = None;
        self.disk_save_error = None;
        self.sheet_list_scroll = 0;
        self.sheet_list_max_scroll.set(0);
        self.sheet_list_visible_slots.set(0);
        self.sheet_list_effective_scroll.set(0);
        self.sheet_list_reveal_selected.set(false);
        self.plan_visible_slots.set(0);
        self.plan_effective_scroll.set(0);
        self.plan_reveal_selected.set(false);
        self.sheet_lightbox = None;
        self.lightbox_frame = None;
        self.show_shot_chars = false;
        self.video_expanded = false;
        self.last_video_viewport_rect.set(None);
        self.review_jump_visible.set(None);
        self.expanded_notice_rendered.set(false);
        self.last_audio_error = None;
        self.startup_loading = false;
        self.cached_large_ws = None;
        self.initial_launch_tab = None;
        self.hover_pos = None;
        self.voice_lane_rect.set(None);
    }
}
