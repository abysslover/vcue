//! Cached `cosmic-text` labels, buttons, tabs, pills, hit-testing, and display-column text wrap.

use crate::pixels::{blit, blit_clipped, rect, rect_border};
pub use crate::text_edit_paint::{wrap_cols, TextFieldPaint, TextMoveKind, TextZone};
use crate::{BORDER, FONT_PX};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use std::collections::HashMap;

/// Window-pixel bounding box `[x0, y0, x1, y1]`.
pub type Rect = [f32; 4];

/// File category for the terminal-free in-app file importer drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePickerKind {
    Script,
    VoiceWav,
    VideoMp4,
    CandidateMp4,
    KeyframePng,
    ShotFirstFrame,
    PlanMarkdown,
    ProjectFolder,
    EpisodeFolder,
    BlockingKeyframe,
    BlockingClipMp4,
}

/// Editable text field target for native IME / text input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextInputTarget {
    ActiveLineText,
    RepairInstruction,
    ShotTitle,
    ShotPrompt,
    LineSpeaker,
    CharacterName,
    BlenderBinPath,
    ReviewJumpInput,
    RemarkInput,
    LicoSessionInput,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    SelectTab(usize),
    ToggleDiagnostics,
    SelectSegment(usize),
    SelectShot(usize),
    SelectLine(usize),
    SelectSheet(usize),
    ScrollSheetList(i32),
    StepSheet(i32),
    PageSheet(i32),
    OpenSheetLightbox(usize, usize),
    CloseSheetLightbox,
    ToggleV0ShotChars,
    ToggleCinemaSubtitle,
    ToggleVideoExpand,
    SelectCharacter(usize),
    SelectViewAngle(usize),
    ToggleSheetLock,
    EditSheetFork,
    EditLineTextDemo,
    TouchLineAudio,
    ToggleLineShotAssignment(usize),
    NudgeShotLineOffset(usize, i32),
    ScrubFrame(u32),
    ScrubGlobalFrame(u32),
    TogglePlay,
    StepFrame(i32),
    SetReviewLoopMode(u8),
    SetReviewSpeed(u8),
    SetReviewRangeIn,
    SetReviewRangeOut,
    SetReviewGlobalRange(u32, u32),
    ClearReviewRange,
    ApplyReviewJump,
    CopyReviewRef,
    ScrollReviewStrip(i32),
    JumpToScriptShot(usize),
    ScrollV0Script(i32),
    ToggleVoiceTrackMute,
    ToggleMusicTrackMute,
    AdjustVoiceTrackGainDb(i32),
    AdjustMusicTrackGainDb(i32),
    SelectTake(String),
    PreviewShotTake(String),
    InsertVersionToRemark(String),
    ScrollShotVersions(i32),
    MarkHere,
    NudgeDefectStart(i32),
    NudgeDefectEnd(i32),
    DragDefectStart(u32),
    DragDefectEnd(u32),
    LoadAnchorCandidates,
    ToggleAnchorOverlay,
    PickBeforeAnchor(u32),
    PickAfterAnchor(u32),
    SetRepairBranch(bool),
    ImportCandidateFromFile(usize),
    SelectCompareTake(usize),
    ScrollCandidates(i32),
    LoopSeamBefore,
    LoopSeamAfter,
    StopLoop,
    AcknowledgeSeamWarning,
    AdoptCandidate,
    ApproveSelectedTake,
    ExportChapter,
    ExportDraftPreview,
    QueueComfyUiDryRun,
    SetShotTier(usize, u8),
    CycleShotTier(usize),
    RunBatchPhase(u8),
    GenerateSheetMock(usize),
    GenerateVoiceMock(usize),
    GenerateBgmMock,
    SelectMainBgmCandidate(usize),
    TogglePlayBgmCandidate(usize),
    SeekBgmCandidate(usize, f32),
    PlayChapterAudioAt(f32),
    ScrollBgmCandidates(i32),
    SubmitRemark,
    SaveLicoSession,
    ToggleLicoSessionPicker,
    CloseLicoSessionPicker,
    RefreshLicoSessions,
    SelectLicoSessionOption(String),
    ScrollLicoSessions(i32),
    FocusLicoManualInput,
    WatchRemarkRange(usize),
    ToggleRemarksDrawer,
    ScrollRemarks(i32),
    SetRemarksBoardFilter(u8),
    SetRemarksBoardPage(usize),
    ToggleRemarkDetail(usize),
    CycleRemarkAbout,
    ResolveRemark(usize),
    CarryForwardRemark(usize),
    RetryRemarkLico(usize),
    OpenShotPriorRemarks,
    RefreshRemarks,
    RunAudioPrefilter,
    ToggleAudioOutput,
    GenerateKeyframeMock,
    SelectFirstFrame(usize),
    ApproveFirstFrame(usize),
    ToggleNoFirstFrame,
    GenerateShotVideoMock,
    PromoteShotVideo,
    GenerateRepairCandidateMock,
    OpenFilePicker(FilePickerKind),
    CloseFilePicker,
    PickBrowserFile(usize),
    LaunchExternalFilePicker,
    FocusTextInput(TextInputTarget),
    FocusTextInputAt(TextInputTarget, usize, bool),
    BlurTextInput,
    CommitText(String),
    SetImePreedit(Option<String>),
    BackspaceText,
    DeleteTextForward,
    DeleteTextWord { forward: bool },
    MoveTextCursor { kind: TextMoveKind, extend: bool },
    MoveTextCursorTo { byte_pos: usize, preferred_x: Option<f32>, affinity_before: bool, extend: bool },
    SelectAllText,
    CopyText,
    CutText,
    PasteText,
    TextUndo,
    TextRedo,
    QueueRepair(usize),
    CancelRepair(usize, usize),
    Undo,
    Redo,
    CancelActive,
    SaveTimeline,
    RefreshCluster,
    CancelJob(usize),
    RetryJob(usize),
    AcceptCue(usize),
    ToggleTheme,
    CycleLanguage,
    NewBlankProject,
    OpenProjectFolder,
    ImportMarkdownPlan,
    ImportEpisodeFolder,
    OpenRecentProject(usize),
    AddShot,
    DeleteShot(usize),
    MoveShotUp(usize),
    MoveShotDown(usize),
    AdjustShotDuration(i32),
    AddLine,
    DeleteLine(usize),
    AddCharacter,
    ScrollShotList(i32),
    ScrollLineList(i32),
    ScrollPicker(i32),
    BrowsePickerDir(usize),
    BrowsePickerParent,
    BrowsePickerHome,
    BrowsePickerWorkspace,
    ConfirmPickerFolder,
    NextWorkflowStep,
    OpenDemoMode,
    SetBlockingMode(u8),
    AssignBlockingSet(Option<String>),
    SelectBlockingSetRef(usize),
    StepBlockingSetRef(i32),
    OpenBlockingSetRefLightbox(usize),
    CloseBlockingSetRefLightbox,
    SetBlockingEditEnd(bool),
    SelectBlockingChar(usize),
    SelectStageHandle(u8, usize),
    MoveBlockingCharTo(usize, i32, i32),
    MoveBlockingCameraTo(i32, i32),
    MoveBlockingTargetTo(i32, i32),
    MoveSelectedBlockingEntityTo(i32, i32),
    CommitBlockingDrag,
    NudgeBlockingCharYaw(usize, i32),
    CycleBlockingCharPose(usize),
    AddBlockingChar,
    RemoveBlockingChar(usize),
    NudgeBlockingFocal(i32),
    ToggleBlockingRainbow,
    ToggleBlockingPanZoom,
    RemoveBlockingKeyframe(usize),
    RenderBlockingAnimatic2D,
    ScrollBlockingShots(i32),
    SaveBlenderBinPath,
    RenderBlenderPasses,
    OpenInBlender,
    ReimportBlenderPasses,
    Quit,
    ForceQuit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub rect: Rect,
    pub action: Action,
}

/// Interactive horizontal timeline scrub region mapping pointer X to a frame index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrubZone {
    pub rect: Rect,
    pub inner_x0: f32,
    pub inner_x1: f32,
    pub total_frames: u32,
    pub is_global: bool,
}

/// Interactive top-down 3D stage canvas region mapping pointer `(x, y)` to world `(x_m, z_m)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageZone {
    pub rect: Rect,
    pub min_x: f32,
    pub max_x: f32,
    pub min_z: f32,
    pub max_z: f32,
}

/// Interactive horizontal ratio scrub bar kind (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RatioZoneKind {
    BgmCandidateSeek(usize),
    ChapterBgmStrip,
}

/// Interactive horizontal scrub region mapping pointer X to a normalized `0.0..=1.0` ratio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RatioZone {
    pub rect: Rect,
    pub inner_x0: f32,
    pub inner_x1: f32,
    pub kind: RatioZoneKind,
}

#[derive(Default)]
pub struct Controls {
    pub hits: Vec<Hit>,
    pub scrub_zones: Vec<ScrubZone>,
    pub ratio_zones: Vec<RatioZone>,
    pub stage_zones: Vec<StageZone>,
    pub text_zones: Vec<TextZone>,
    pub text_scroll: HashMap<TextInputTarget, (f32, f32)>,
    labels: HashMap<(String, bool, u16), (Buffer, f32)>,
    wrapped: HashMap<(String, bool, u16, u16, bool), (Buffer, usize, f32, f32)>,
    pub scale: f32,
    pub font_px: f32,
    /// Number of unique `cosmic-text` shaping runs performed since startup.
    pub shapes: u64,
}

impl Controls {
    pub fn begin(&mut self, scale: f32, font_px: f32) {
        self.hits.clear();
        self.scrub_zones.clear();
        self.ratio_zones.clear();
        self.stage_zones.clear();
        self.text_zones.clear();
        let fp = if font_px <= 0.0 { FONT_PX } else { font_px };
        let sc = if scale <= 0.0 { 1.0 } else { scale };
        let metrics_changed =
            (self.scale - sc).abs() > f32::EPSILON || (self.font_px - fp).abs() > f32::EPSILON;
        if metrics_changed || self.labels.len() > 800 {
            self.labels.clear();
        }
        if metrics_changed || self.wrapped.len() > 800 {
            self.wrapped.clear();
        }
        self.scale = sc;
        self.font_px = fp;
    }

    pub(crate) fn shape_wrapped_cached(
        &mut self,
        fs: &mut FontSystem,
        text: &str,
        bold: bool,
        size_pct: u16,
        max_w: f32,
        centered: bool,
    ) -> &mut (Buffer, usize, f32, f32) {
        let clamped_w = max_w.max(24.0);
        let w_key = clamped_w.round().clamp(24.0, u16::MAX as f32) as u16;
        let key = (text.to_string(), bold, size_pct, w_key, centered);
        let fp = if self.font_px <= 0.0 {
            FONT_PX
        } else {
            self.font_px
        };
        let sc = (if self.scale <= 0.0 { 1.0 } else { self.scale }) * (size_pct as f32 / 100.0);
        let lh = (fp + 4.0) * sc;
        let shapes = &mut self.shapes;
        self.wrapped.entry(key).or_insert_with(|| {
            let mut b = Buffer::new(fs, Metrics::new(fp * sc, lh));
            b.set_wrap(Wrap::WordOrGlyph);
            b.set_size(Some(clamped_w), None);
            let safe_text = crate::text_edit_paint::sanitize_text_for_shaping(text, true);
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
            b.set_text(safe_text.as_ref(), &attrs, Shaping::Advanced, centered.then_some(Align::Center));
            b.shape_until_scroll(fs, false);
            let (mut lines, mut max_line_w) = (0usize, 0.0f32);
            for run in b.layout_runs() {
                lines += 1;
                max_line_w = max_line_w.max(run.line_w);
            }
            let total_h = (lines.max(1) as f32) * lh;
            *shapes += 1;
            (b, lines.max(1), total_h, max_line_w)
        })
    }

    /// Measure wrapped `(line_count, height_px)` for `text` inside `max_w` using `cosmic-text`.
    pub fn measure_wrapped(
        &mut self,
        fs: &mut FontSystem,
        text: &str,
        bold: bool,
        size_pct: u16,
        max_w: f32,
    ) -> (usize, f32) {
        let entry = self.shape_wrapped_cached(fs, text, bold, size_pct, max_w, false);
        (entry.1, entry.2)
    }

    /// Draw multi-line word/glyph-wrapped text clipped to `[x, x + max_w)` and `y < max_y`.
    /// Returns the total vertical height consumed (or `0.0` if skipped because `y >= max_y`).
    #[allow(clippy::too_many_arguments)]
    pub fn text_wrapped(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        x: f32,
        y: f32,
        max_w: f32,
        max_y: f32,
        text: &str,
        bold: bool,
        size_pct: u16,
        ink: Color,
    ) -> f32 {
        if y >= max_y || max_w <= 8.0 {
            return 0.0;
        }
        let entry = self.shape_wrapped_cached(fs, text, bold, size_pct, max_w, false);
        let consumed_h = entry.2;
        blit_clipped(
            &mut entry.0,
            fs,
            swash,
            buf,
            width,
            height,
            x as i32,
            y as i32,
            (x + max_w).round() as i32,
            max_y.round() as i32,
            ink,
        );
        consumed_h
    }

    fn shape_cached(
        &mut self,
        fs: &mut FontSystem,
        text: &str,
        bold: bool,
        size_pct: u16,
    ) -> &mut (Buffer, f32) {
        let key = (text.to_string(), bold, size_pct);
        let fp = if self.font_px <= 0.0 {
            FONT_PX
        } else {
            self.font_px
        };
        let sc = (if self.scale <= 0.0 { 1.0 } else { self.scale }) * (size_pct as f32 / 100.0);
        let lh = fp + 4.0;
        let shapes = &mut self.shapes;
        self.labels.entry(key).or_insert_with(|| {
            let mut b = Buffer::new(fs, Metrics::new(fp * sc, lh * sc));
            b.set_wrap(Wrap::None);
            b.set_size(Some(4000.0), Some(lh * sc * 1.4));
            let safe_text = crate::text_edit_paint::sanitize_text_for_shaping(text, false);
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
            b.set_text(safe_text.as_ref(), &attrs, Shaping::Advanced, None);
            b.shape_until_scroll(fs, true);
            let width = b.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
            *shapes += 1;
            (b, width)
        })
    }

    pub fn width(&mut self, fs: &mut FontSystem, text: &str) -> f32 {
        self.shape_cached(fs, text, false, 100).1
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        x: f32,
        y: f32,
        clip_x: i32,
        text: &str,
        ink: Color,
    ) -> f32 {
        let entry = self.shape_cached(fs, text, false, 100);
        let w = entry.1;
        blit(
            &mut entry.0,
            fs,
            swash,
            buf,
            width,
            height,
            x as i32,
            y as i32,
            clip_x,
            ink,
        );
        w
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_styled(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        x: f32,
        y: f32,
        clip_x: i32,
        text: &str,
        bold: bool,
        size_pct: u16,
        ink: Color,
    ) -> f32 {
        let entry = self.shape_cached(fs, text, bold, size_pct);
        let w = entry.1;
        blit(
            &mut entry.0,
            fs,
            swash,
            buf,
            width,
            height,
            x as i32,
            y as i32,
            clip_x,
            ink,
        );
        w
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        r: Rect,
        label: &str,
        fill_color: u32,
        ink: Color,
        action: Action,
    ) {
        let x = r[0] as i32;
        let y = r[1] as i32;
        let w = (r[2] - r[0]) as i32;
        let h = (r[3] - r[1]) as i32;
        rect(buf, width, height, x, y, w, h, fill_color);
        rect_border(buf, width, height, x, y, w, h, 1, BORDER);
        let tw = self.width(fs, label);
        let pad_x = ((r[2] - r[0] - tw).max(0.0) * 0.5).max(4.0);
        let pad_y = ((r[3] - r[1] - (self.font_px + 4.0) * self.scale).max(0.0) * 0.5).max(2.0);
        self.text(
            fs,
            swash,
            buf,
            width,
            height,
            r[0] + pad_x,
            r[1] + pad_y,
            (r[2] - 2.0) as i32,
            label,
            ink,
        );
        self.hits.push(Hit { rect: r, action });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tab_button(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        r: Rect,
        label: &str,
        active: bool,
        active_fill: u32,
        idle_fill: u32,
        accent_bar: u32,
        ink: Color,
        action: Action,
    ) {
        let fill_color = if active { active_fill } else { idle_fill };
        self.button(fs, swash, buf, width, height, r, label, fill_color, ink, action);
        if active {
            rect(
                buf,
                width,
                height,
                r[0] as i32,
                (r[3] - 3.0) as i32,
                (r[2] - r[0]) as i32,
                3,
                accent_bar,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pill(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        buf: &mut [u32],
        width: usize,
        height: usize,
        x: f32,
        y: f32,
        label: &str,
        fill_color: u32,
        ink: Color,
    ) -> f32 {
        let tw = self.shape_cached(fs, label, true, 85).1;
        let pw = (tw + 14.0).ceil();
        let ph = 20.0;
        rect(buf, width, height, x as i32, y as i32, pw as i32, ph as i32, fill_color);
        self.text_styled(
            fs,
            swash,
            buf,
            width,
            height,
            x + 7.0,
            y + 2.0,
            (x + pw - 2.0) as i32,
            label,
            true,
            85,
            ink,
        );
        pw
    }

    pub fn target(&mut self, r: Rect, action: Action) {
        self.hits.push(Hit { rect: r, action });
    }

    /// Register a horizontal per-shot timeline scrub region resolving clicks to `Action::ScrubFrame(frame)`.
    pub fn scrub_zone(&mut self, rect: Rect, inner_x0: f32, inner_x1: f32, total_frames: u32) {
        self.scrub_zones.push(ScrubZone {
            rect,
            inner_x0,
            inner_x1,
            total_frames,
            is_global: false,
        });
    }

    /// Register a horizontal chapter-wide scrub region resolving clicks to `Action::ScrubGlobalFrame(frame)`.
    pub fn global_scrub_zone(
        &mut self,
        rect: Rect,
        inner_x0: f32,
        inner_x1: f32,
        total_frames: u32,
    ) {
        self.scrub_zones.push(ScrubZone {
            rect,
            inner_x0,
            inner_x1,
            total_frames,
            is_global: true,
        });
    }

    /// Map pointer X coordinate to a local frame index using the topmost per-shot scrub zone.
    pub fn frame_at_x(&self, x: f32) -> Option<u32> {
        let z = self
            .scrub_zones
            .iter()
            .rev()
            .find(|z| !z.is_global)
            .or_else(|| self.scrub_zones.last())?;
        let span = (z.inner_x1 - z.inner_x0).max(1.0);
        let frac = ((x - z.inner_x0) / span).clamp(0.0, 1.0);
        let max_frame = z.total_frames.saturating_sub(1);
        Some((frac * max_frame as f32).round() as u32)
    }

    /// Map pointer X coordinate to a global 0-based frame index using the topmost global scrub zone.
    pub fn global_frame_at_x(&self, x: f32) -> Option<u32> {
        let z = self.scrub_zones.iter().rev().find(|z| z.is_global)?;
        let span = (z.inner_x1 - z.inner_x0).max(1.0);
        let frac = ((x - z.inner_x0) / span).clamp(0.0, 1.0);
        let max_frame = z.total_frames.saturating_sub(1);
        Some((frac * max_frame as f32).round() as u32)
    }

    /// Register a horizontal normalized-ratio scrub region (`0.0..=1.0`).
    pub fn ratio_zone(&mut self, rect: Rect, inner_x0: f32, inner_x1: f32, kind: RatioZoneKind) {
        self.ratio_zones.push(RatioZone {
            rect,
            inner_x0,
            inner_x1,
            kind,
        });
    }

    /// Register an interactive top-down 3D stage canvas mapping `(px, py)` -> world `(x_m, z_m)`.
    pub fn stage_zone(&mut self, rect: Rect, min_x: f32, max_x: f32, min_z: f32, max_z: f32) {
        self.stage_zones.push(StageZone {
            rect,
            min_x,
            max_x,
            min_z,
            max_z,
        });
    }

    /// Map pointer `(x, y)` to clamped world `(x_cm, z_cm)` using the topmost stage zone.
    pub fn stage_world_cm_at(&self, x: f32, y: f32) -> Option<(i32, i32)> {
        let z = self.stage_zones.last()?;
        let w = (z.rect[2] - z.rect[0]).max(1.0);
        let h = (z.rect[3] - z.rect[1]).max(1.0);
        let fx = ((x - z.rect[0]) / w).clamp(0.0, 1.0);
        let fz = ((y - z.rect[1]) / h).clamp(0.0, 1.0);
        let wx = z.min_x + fx * (z.max_x - z.min_x);
        let wz = z.min_z + fz * (z.max_z - z.min_z);
        Some(((wx * 100.0).round() as i32, (wz * 100.0).round() as i32))
    }

    /// Resolve click at `(x, y)`; explicit controls drawn last (topmost) win, then scrub/stage zones.
    pub fn hit_at(&self, x: f32, y: f32) -> Option<Action> {
        if let Some(hit) = self
            .hits
            .iter()
            .rev()
            .find(|h| x >= h.rect[0] && x < h.rect[2] && y >= h.rect[1] && y < h.rect[3])
        {
            return Some(hit.action.clone());
        }
        if let Some(act) = self
            .scrub_zones
            .iter()
            .rev()
            .find(|z| x >= z.rect[0] && x < z.rect[2] && y >= z.rect[1] && y < z.rect[3])
            .map(|z| {
                let span = (z.inner_x1 - z.inner_x0).max(1.0);
                let frac = ((x - z.inner_x0) / span).clamp(0.0, 1.0);
                let max_frame = z.total_frames.saturating_sub(1);
                let frame = (frac * max_frame as f32).round() as u32;
                if z.is_global {
                    Action::ScrubGlobalFrame(frame)
                } else {
                    Action::ScrubFrame(frame)
                }
            })
        {
            return Some(act);
        }
        if let Some(act) = self
            .ratio_zones
            .iter()
            .rev()
            .find(|z| x >= z.rect[0] && x < z.rect[2] && y >= z.rect[1] && y < z.rect[3])
            .map(|z| {
                let span = (z.inner_x1 - z.inner_x0).max(1.0);
                let frac = ((x - z.inner_x0) / span).clamp(0.0, 1.0);
                match z.kind {
                    RatioZoneKind::BgmCandidateSeek(idx) => Action::SeekBgmCandidate(idx, frac),
                    RatioZoneKind::ChapterBgmStrip => Action::PlayChapterAudioAt(frac),
                }
            })
        {
            return Some(act);
        }
        self.stage_zones
            .iter()
            .rev()
            .find(|z| x >= z.rect[0] && x < z.rect[2] && y >= z.rect[1] && y < z.rect[3])
            .map(|z| {
                let w = (z.rect[2] - z.rect[0]).max(1.0);
                let h = (z.rect[3] - z.rect[1]).max(1.0);
                let fx = ((x - z.rect[0]) / w).clamp(0.0, 1.0);
                let fz = ((y - z.rect[1]) / h).clamp(0.0, 1.0);
                let wx = z.min_x + fx * (z.max_x - z.min_x);
                let wz = z.min_z + fz * (z.max_z - z.min_z);
                Action::MoveSelectedBlockingEntityTo(
                    (wx * 100.0).round() as i32,
                    (wz * 100.0).round() as i32,
                )
            })
    }
}

pub fn fill(buf: &mut [u32], width: usize, height: usize, r: Rect, color: u32) {
    rect(
        buf,
        width,
        height,
        r[0] as i32,
        r[1] as i32,
        (r[2] - r[0]) as i32,
        (r[3] - r[1]) as i32,
        color,
    );
}
