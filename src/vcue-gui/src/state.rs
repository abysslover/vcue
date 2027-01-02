//! Workbench state hydrated strictly from `vcue_project.json` + `vcue_history.json` (`ProjectV4`),
//! with welcoming Start Screen on empty directories and explicit opt-in `WorkbenchState::demo`.
use crate::bg_worker::{ActiveBgJob, ProxyPrefetcher};
use crate::objects_state::ObjectsUiState;
pub use crate::state_types::{
    BgmUiState, BlockingUiState, ClusterJobView, ExportSummary, LineAudioPreview, RemarksUiState,
    SeamLoopMode, TextCursorState, V0MainState, WorkbenchTab,
};
use crate::v4_demo::{demo_cluster, demo_history, demo_jobs, demo_project, empty_cluster, empty_project};
use crate::v4_import_ui::FilePickerState;
use crate::v4_review_actions::ReviewPlayerState;
use crate::v4_text_input::{init_i18n_and_prefs, should_record_recent_path};
use crate::workspace::{
    build_line_audio_cache, estimate_workspace_media_bytes, load_or_init_model_catalog,
    load_real_jobs, load_sheet_view_thumbnail, run_bgm_prefilter_cache,
    run_bgm_prefilter_cache_bounded, run_line_prefilter_cache, scan_candidate_videos,
    LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use vcue_audio::{AudioPrefilterReport, AudioSyncClock, ChapterAudioPlayer};
use vcue_core::{load_v4_workspace_recovering_history, validate_chapter_line_timings, LineTimingViolation};
use vcue_gui_primitives::{controls::TextInputTarget, i18n::I18n, prefs::UserPrefs, theme::Choice};
use vcue_job::ModelCatalog;
use vcue_memguard::Limits;
use vcue_model::{
    audit_project_tiers_with_history, load_json, ChangeImpactReport, ChapterTierSummary,
    ComputeClusterConfig, ProjectHistoryV4, ProjectV4, Repair, RepairAfter, Sheet, Shot,
    StaleStatus, Take, PROJECT_V4_FILENAME,
};
use vcue_splice::{AnchorCandidateFrame, ProxyFrameWindow, RgbFrame};

pub struct WorkbenchState {
    pub workspace_dir: PathBuf,
    pub is_demo: bool,
    pub project_loaded: bool,
    pub missing_project: bool,
    pub i18n: I18n,
    pub prefs: UserPrefs,
    pub load_errors: Vec<String>,
    pub project: ProjectV4,
    pub history: ProjectHistoryV4,
    pub change_impact: ChangeImpactReport,
    pub line_timing_violations: Vec<LineTimingViolation>,
    pub model_catalog: ModelCatalog,
    pub tier_summary: ChapterTierSummary,
    pub active_tab: WorkbenchTab,
    pub show_diagnostics: bool,
    pub show_anchor_picker: bool,
    pub theme_choice: Choice,
    pub selected_shot: usize,
    pub selected_line: usize,
    pub selected_sheet: usize,
    pub selected_view_angle: usize,
    pub shot_scroll: usize,
    pub line_scroll: usize,
    pub playhead_frame: u32,
    pub playing: bool,
    pub sync_clock: AudioSyncClock,
    pub audio_player: ChapterAudioPlayer,
    pub audio_muted: bool,
    pub seam_loop: SeamLoopMode,
    pub seam_loop_target: Option<(String, String, bool)>,
    pub seam_loop_take_id: Option<String>,
    pub seam_loop_seen_frames: BTreeSet<u32>,
    pub seam_loop_revolutions: u64,
    pub seam_loop_seen_end: bool,
    pub audio_loop_rev_baseline: u64,
    pub defect_start: u32,
    pub defect_end: u32,
    pub mark_toggle_end: bool,
    pub before_anchor_frame: u32,
    pub after_anchor_frame: u32,
    pub before_anchor_picked: bool,
    pub after_anchor_picked: bool,
    pub last_anchor_source_take_id: Option<String>,
    pub keep_after: bool,
    pub repair_instruction: String,
    pub selected_keyframe_path: Option<PathBuf>,
    pub anchor_before_candidates: Vec<AnchorCandidateFrame>,
    pub anchor_after_candidates: Vec<AnchorCandidateFrame>,
    pub candidate_files: Vec<PathBuf>,
    pub candidate_scroll: usize,
    pub compare_take_id: Option<String>,
    pub proxy_window: Option<ProxyFrameWindow>,
    pub proxy_take_id: Option<String>,
    pub proxy_in_frame: u32,
    pub(crate) proxy_cache: Vec<(String, u32, ProxyFrameWindow)>,
    pub(crate) proxy_prefetcher: ProxyPrefetcher,
    pub(crate) async_ui: crate::async_media::AsyncUiState,
    pub(crate) bg_job: Option<ActiveBgJob>,
    pub file_picker: Option<FilePickerState>,
    pub focused_text_input: Option<TextInputTarget>,
    pub ime_preedit: Option<String>,
    pub text_cursor: TextCursorState,
    pub(crate) project_mutation_gen: u64,
    pub(crate) text_edit_session_gen: Option<u64>,
    pub(crate) take_hash_cache: BTreeMap<String, (PathBuf, u64, u64, String, bool)>,
    pub pending_quit_confirm: bool,
    pub base_load_errors: Vec<String>,
    pub line_audio_cache: BTreeMap<String, LineAudioPreview>,
    pub prefilter_cache: BTreeMap<String, AudioPrefilterReport>,
    pub bgm_prefilter_cache: BTreeMap<String, AudioPrefilterReport>,
    pub sheet_view_cache: BTreeMap<(String, usize), RgbFrame>,
    pub first_frame_cache: BTreeMap<String, RgbFrame>,
    pub jobs: Vec<ClusterJobView>,
    pub cluster: ComputeClusterConfig,
    pub export_summary: Option<ExportSummary>,
    pub last_dry_run_tickets: usize,
    pub dirty: bool,
    pub auto_saved_note: String,
    pub status_line: String,
    pub limits: Limits,
    pub rss_kib: u64,
    pub objects_ui: ObjectsUiState,
    pub blocking_ui: BlockingUiState,
    pub review: ReviewPlayerState,
    pub bgm_preview_candidate_id: Option<String>,
    pub bgm_preview_pos_sec: f64,
    pub bgm_preview_dur_sec: f64,
    pub bgm_preview_playing: bool,
    pub bgm_ui: BgmUiState,
    pub remarks: RemarksUiState,
    pub v0: V0MainState,
    pub ux_keys: crate::click_hints::ShortcutUiState,
    pub diag_advisor: crate::diag_advisor::DiagAdvisorCache,
}

impl Drop for WorkbenchState {
    fn drop(&mut self) {
        self.try_flush_pending_workspace_save_nonblocking();
        self.audio_player.stop();
        self.proxy_prefetcher.reset();
        self.async_ui.impact_worker.cancel();
        self.async_ui.first_frame_worker.cancel();
        self.async_ui.lico_sessions_worker.cancel();
        self.async_ui.startup_workers.cancel_all();
        if let Some(ref job) = self.bg_job {
            job.request_cancel();
        }
        self.bg_job = None;
    }
}

impl WorkbenchState {
    /// Load a real v0.0.4 workspace using default language resolution (`VCUE_LANG` > prefs > `"en"`).
    pub fn load_workspace(workspace_dir: Option<&Path>) -> Self {
        Self::load_workspace_with_lang(workspace_dir, None)
    }

    /// Load a real v0.0.4 workspace from `vcue_project.json` + `vcue_history.json` with an
    /// optional explicit language code override (`--lang <code>`).
    /// Never falls back to synthetic demo data on missing or corrupt files.
    pub fn load_workspace_with_lang(
        workspace_dir: Option<&Path>,
        lang_override: Option<&str>,
    ) -> Self {
        let dir = workspace_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let (i18n, mut prefs) = init_i18n_and_prefs(&dir, lang_override);
        let project_file_exists = dir.join(PROJECT_V4_FILENAME).exists();

        let mut load_errors = Vec::new();
        let mut interrupted_notice: Option<String> = None;
        let (project, history, project_loaded, missing_project) = if !project_file_exists {
            (empty_project(), ProjectHistoryV4::new(), false, true)
        } else {
            match load_v4_workspace_recovering_history(&dir) {
                Ok((p, mut h, hist_warn)) => {
                    if let Some(w) = hist_warn {
                        load_errors.push(w);
                    }
                    if let Some(note) = h.interrupted_job_note.take() {
                        load_errors.push(i18n.tf("status.interrupted_job", &[("note", &note)]));
                        interrupted_notice = Some(note);
                    }
                    (p, h, true, false)
                }
                Err(e) => {
                    load_errors.push(format!("Failed to load {PROJECT_V4_FILENAME}: {e}"));
                    (empty_project(), ProjectHistoryV4::new(), false, false)
                }
            }
        };

        if project_loaded && should_record_recent_path(&dir) {
            prefs.record_recent(&dir);
            let _ = prefs.save();
        }

        let cluster = load_json::<ComputeClusterConfig>(dir.join("vcue_cluster.json"))
            .unwrap_or_else(|_| empty_cluster());
        let model_catalog = load_or_init_model_catalog(&dir);
        let tier_summary = audit_project_tiers_with_history(&project, Some(&history));
        let jobs = load_real_jobs(&dir);
        let candidate_files = scan_candidate_videos(&dir);
        let large_ws = project_loaded
            && estimate_workspace_media_bytes(&dir, &project)
                > LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES;
        let (line_audio_cache, prefilter_cache, bgm_prefilter_cache) =
            if project_loaded && !large_ws {
                (
                    build_line_audio_cache(&dir, &project),
                    run_line_prefilter_cache(&dir, &project),
                    run_bgm_prefilter_cache_bounded(&dir, &project, 8 * 1024 * 1024),
                )
            } else {
                (BTreeMap::new(), BTreeMap::new(), BTreeMap::new())
            };

        let fps_u32 = project.chapter.fps.max(1);
        let fps = fps_u32 as f64;
        let sync_clock = AudioSyncClock::new(fps, 48_000)
            .unwrap_or_else(|_| AudioSyncClock::new(24.0, 48_000).unwrap());
        let audio_player = ChapterAudioPlayer::new_auto(fps_u32);

        let selected_shot = history
            .selected_shot_id
            .as_deref()
            .and_then(|sid| project.chapter.shot_ids.iter().position(|id| id == sid))
            .unwrap_or(0);

        let status_line = if missing_project {
            i18n.t("status.welcome_ready").to_string()
        } else if !project_loaded {
            let err_str = load_errors
                .first()
                .map(String::as_str)
                .unwrap_or(PROJECT_V4_FILENAME);
            i18n.tf("status.error", &[("message", err_str)])
        } else if let Some(ref note) = interrupted_notice {
            format!(
                "{} ({} | {} shots)",
                i18n.tf("status.interrupted_job", &[("note", note)]),
                project.chapter.title,
                project.chapter.shot_ids.len()
            )
        } else {
            let shots_s = project.chapter.shot_ids.len().to_string();
            let takes_s = project.takes.len().to_string();
            i18n.tf(
                "status.workspace_loaded",
                &[
                    ("title", &project.chapter.title),
                    ("shots", &shots_s),
                    ("takes", &takes_s),
                ],
            )
        };

        let auto_saved_note = if project_loaded {
            i18n.t("status.autosaved").to_string()
        } else if missing_project {
            i18n.t("status.no_project_note").to_string()
        } else {
            i18n.t("status.save_blocked_note").to_string()
        };

        let change_impact = project.compute_change_impact();
        let line_timing_violations = Vec::new();
        let base_load_errors = load_errors.clone();

        let mut state = Self {
            workspace_dir: dir,
            is_demo: false,
            project_loaded,
            missing_project,
            i18n,
            prefs,
            load_errors,
            project,
            history,
            change_impact,
            line_timing_violations,
            model_catalog,
            tier_summary,
            active_tab: WorkbenchTab::Main,
            show_diagnostics: false,
            show_anchor_picker: false,
            theme_choice: Choice::Dark,
            selected_shot,
            selected_line: 0,
            selected_sheet: 0,
            selected_view_angle: 0,
            shot_scroll: 0,
            line_scroll: 0,
            playhead_frame: 0,
            playing: false,
            sync_clock,
            audio_player,
            audio_muted: false,
            seam_loop: SeamLoopMode::None,
            seam_loop_target: None,
            seam_loop_take_id: None,
            seam_loop_seen_frames: BTreeSet::new(),
            seam_loop_revolutions: 0,
            seam_loop_seen_end: false,
            audio_loop_rev_baseline: 0,
            defect_start: 0,
            defect_end: 24,
            mark_toggle_end: false,
            before_anchor_frame: 0,
            after_anchor_frame: 30,
            before_anchor_picked: false,
            after_anchor_picked: false,
            last_anchor_source_take_id: None,
            keep_after: true,
            repair_instruction: String::new(),
            selected_keyframe_path: None,
            anchor_before_candidates: Vec::new(),
            anchor_after_candidates: Vec::new(),
            candidate_files,
            candidate_scroll: 0,
            compare_take_id: None,
            proxy_window: None,
            proxy_take_id: None,
            proxy_in_frame: 0,
            proxy_cache: Vec::new(),
            proxy_prefetcher: ProxyPrefetcher::new(),
            async_ui: crate::async_media::AsyncUiState::new(),
            bg_job: None,
            file_picker: None,
            focused_text_input: None,
            ime_preedit: None,
            text_cursor: TextCursorState::default(),
            project_mutation_gen: 0,
            text_edit_session_gen: None,
            take_hash_cache: BTreeMap::new(),
            pending_quit_confirm: false,
            base_load_errors,
            line_audio_cache,
            prefilter_cache,
            bgm_prefilter_cache,
            sheet_view_cache: BTreeMap::new(),
            first_frame_cache: BTreeMap::new(),
            jobs,
            cluster,
            export_summary: None,
            last_dry_run_tickets: 0,
            dirty: false,
            auto_saved_note,
            status_line,
            limits: Limits::default(), rss_kib: 0,
            objects_ui: ObjectsUiState::new(),
            blocking_ui: BlockingUiState::new(None),
            review: ReviewPlayerState::new(), bgm_preview_candidate_id: None,
            bgm_preview_pos_sec: 0.0, bgm_preview_dur_sec: 0.0, bgm_preview_playing: false,
            bgm_ui: BgmUiState::default(), remarks: RemarksUiState::default(),
            v0: V0MainState::default(), ux_keys: crate::click_hints::ShortcutUiState::default(), diag_advisor: crate::diag_advisor::DiagAdvisorCache::default(),
        };
        state.blocking_ui = BlockingUiState::new(state.prefs.blender_bin.as_deref());
        state.refresh_diag_advisor_offline();

        if state.project_loaded {
            state.v0.cached_large_ws = Some(large_ws);
            if large_ws { state.refresh_change_impact_async(); } else { state.refresh_change_impact(); }
            let restored_frame = state.history.playhead_frame;
            state.sync_shot_context_inner(Some(restored_frame), false);
            state.init_remarks_on_open();
            if large_ws { state.request_v0_waveform_async(); } else { state.ensure_v0_waveform_cached(); }
            state.sync_v0_script_autoscroll();
            state.sync_disk_watch_stamps();
        }
        state
    }

    /// Construct an explicit `--demo` v0.0.4 workbench state (save disabled).
    pub fn demo(workspace_dir: Option<&Path>) -> Self {
        Self::demo_with_lang(workspace_dir, None)
    }

    pub fn demo_with_lang(workspace_dir: Option<&Path>, lang_override: Option<&str>) -> Self {
        let dir = workspace_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let (i18n, prefs) = init_i18n_and_prefs(&dir, lang_override);
        let project = demo_project();
        let history = demo_history();
        let model_catalog = ModelCatalog::default_pre_gpu();
        let tier_summary = audit_project_tiers_with_history(&project, Some(&history));
        let fps_u32 = project.chapter.fps.max(1);
        let fps = fps_u32 as f64;
        let sync_clock = AudioSyncClock::new(fps, 48_000)
            .unwrap_or_else(|_| AudioSyncClock::new(24.0, 48_000).unwrap());
        let audio_player = ChapterAudioPlayer::new_auto(fps_u32);
        let selected_shot = history
            .selected_shot_id
            .as_deref()
            .and_then(|sid| project.chapter.shot_ids.iter().position(|id| id == sid))
            .unwrap_or(0);
        let restored_frame = history.playhead_frame;

        let change_impact = project.compute_change_impact();
        let line_timing_violations = validate_chapter_line_timings(&dir, &project);
        let auto_saved_note = i18n.t("status.demo_save_disabled").to_string();
        let status_line = i18n.t("status.demo_loaded").to_string();

        let mut state = Self {
            workspace_dir: dir,
            is_demo: true,
            project_loaded: true,
            missing_project: false,
            i18n,
            prefs,
            load_errors: Vec::new(),
            project,
            history,
            change_impact,
            line_timing_violations,
            model_catalog,
            tier_summary,
            active_tab: WorkbenchTab::Main,
            show_diagnostics: false,
            show_anchor_picker: false,
            theme_choice: Choice::Dark,
            selected_shot,
            selected_line: 0,
            selected_sheet: 0,
            selected_view_angle: 0,
            shot_scroll: 0,
            line_scroll: 0,
            playhead_frame: restored_frame,
            playing: false,
            sync_clock,
            audio_player,
            audio_muted: false,
            seam_loop: SeamLoopMode::None,
            seam_loop_target: None,
            seam_loop_take_id: None,
            seam_loop_seen_frames: BTreeSet::new(),
            seam_loop_revolutions: 0,
            seam_loop_seen_end: false,
            audio_loop_rev_baseline: 0,
            defect_start: 40,
            defect_end: 68,
            mark_toggle_end: false,
            before_anchor_frame: 32,
            after_anchor_frame: 84,
            before_anchor_picked: true,
            after_anchor_picked: true,
            last_anchor_source_take_id: None,
            keep_after: true,
            repair_instruction: String::new(),
            selected_keyframe_path: None,
            anchor_before_candidates: Vec::new(),
            anchor_after_candidates: Vec::new(),
            candidate_files: Vec::new(),
            candidate_scroll: 0,
            compare_take_id: None,
            proxy_window: None,
            proxy_take_id: None,
            proxy_in_frame: 0,
            proxy_cache: Vec::new(),
            proxy_prefetcher: ProxyPrefetcher::new(),
            async_ui: crate::async_media::AsyncUiState::new(),
            bg_job: None,
            file_picker: None,
            focused_text_input: None,
            ime_preedit: None,
            text_cursor: TextCursorState::default(),
            project_mutation_gen: 0,
            text_edit_session_gen: None,
            take_hash_cache: BTreeMap::new(),
            pending_quit_confirm: false,
            base_load_errors: Vec::new(),
            line_audio_cache: BTreeMap::new(),
            prefilter_cache: BTreeMap::new(),
            bgm_prefilter_cache: BTreeMap::new(),
            sheet_view_cache: BTreeMap::new(),
            first_frame_cache: BTreeMap::new(),
            jobs: demo_jobs(),
            cluster: demo_cluster(),
            export_summary: None,
            last_dry_run_tickets: 0,
            dirty: false,
            auto_saved_note,
            status_line,
            limits: Limits::default(), rss_kib: 0,
            objects_ui: ObjectsUiState::new(),
            blocking_ui: BlockingUiState::new(None),
            review: ReviewPlayerState::new(), bgm_preview_candidate_id: None,
            bgm_preview_pos_sec: 0.0, bgm_preview_dur_sec: 0.0, bgm_preview_playing: false,
            bgm_ui: BgmUiState::default(), remarks: RemarksUiState::default(),
            v0: V0MainState::default(), ux_keys: crate::click_hints::ShortcutUiState::default(), diag_advisor: crate::diag_advisor::DiagAdvisorCache::default(),
        };
        state.blocking_ui = BlockingUiState::new(state.prefs.blender_bin.as_deref());
        state.reset_diag_advisor_for_demo();
        state.objects_ui.sync_from_project(&state.project);
        state.sync_shot_context(Some(restored_frame));
        state.refresh_blocking_eval();
        state.ensure_v0_waveform_cached();
        state.sync_v0_script_autoscroll();
        state
    }

    pub fn undo_depth(&self) -> usize {
        self.history.undo_stack.len()
    }

    pub fn redo_depth(&self) -> usize {
        self.history.redo_stack.len()
    }

    pub fn ordered_shots(&self) -> Vec<&Shot> {
        self.project
            .chapter
            .shot_ids
            .iter()
            .filter_map(|id| self.project.shot(id))
            .collect()
    }

    pub fn current_shot(&self) -> Option<&Shot> {
        let sid = self.project.chapter.shot_ids.get(self.selected_shot)?;
        self.project.shot(sid)
    }

    pub fn current_shot_frames(&self) -> u32 {
        self.current_shot()
            .map(|s| s.duration_frames.max(1))
            .unwrap_or(1)
    }

    pub fn current_sheet(&self) -> Option<&Sheet> {
        self.project.sheets.get(self.selected_sheet)
    }

    /// Active repair record for the currently selected shot (prefers `history.active_repair_id`).
    pub fn active_repair_for_shot(&self) -> Option<&Repair> {
        let shot = self.current_shot()?;
        if let Some(ref rid) = self.history.active_repair_id {
            if let Some(rep) = self.project.repair(rid) {
                if self
                    .project
                    .take(&rep.base_take_id)
                    .is_some_and(|t| t.shot_id == shot.id)
                {
                    return Some(rep);
                }
            }
        }
        self.project.repairs.iter().rev().find(|rep| {
            self.project
                .take(&rep.base_take_id)
                .is_some_and(|t| t.shot_id == shot.id)
        })
    }

    /// Ordered comparison takes for current shot: index 0 = base take, index 1.. = repair candidates.
    pub fn compare_take_ids(&self) -> Vec<String> {
        let Some(shot) = self.current_shot() else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        if let Some(rep) = self.active_repair_for_shot() {
            ids.push(rep.base_take_id.clone());
            for cid in &rep.candidate_take_ids {
                if !ids.contains(cid) {
                    ids.push(cid.clone());
                }
            }
        } else if let Some(ref sel) = shot.selected_take_id {
            ids.push(sel.clone());
        }
        for t in &self.project.takes {
            if t.shot_id == shot.id && !ids.contains(&t.id) {
                ids.push(t.id.clone());
            }
        }
        ids
    }

    pub fn active_preview_take(&self) -> Option<&Take> {
        if let Some(ref tid) = self.compare_take_id {
            if let Some(t) = self.project.take(tid) {
                return Some(t);
            }
        }
        let shot = self.current_shot()?;
        let tid = shot.selected_take_id.as_deref()?;
        self.project.take(tid)
    }

    pub fn current_proxy_frame(&self) -> Option<&RgbFrame> {
        let active_id = self.active_preview_take().map(|t| t.id.as_str())?;
        if self.proxy_take_id.as_deref() != Some(active_id) {
            return None;
        }
        self.proxy_window.as_ref()?.ring.get(self.playhead_frame)
    }

    pub fn proxy_ring_bytes(&self) -> usize {
        self.proxy_window
            .as_ref()
            .map(|w| w.ring.estimated_bytes())
            .unwrap_or(0)
    }

    pub fn proxy_ring_frames(&self) -> usize {
        self.proxy_window.as_ref().map(|w| w.ring.len()).unwrap_or(0)
    }

    /// Human-centric footer counts: `(running_jobs, needs_review_shots)`.
    pub fn human_summary_counts(&self) -> (usize, usize) {
        let mut running = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state.as_str(), "planned" | "submitted"))
            .count();
        if self.bg_job.is_some() {
            running += 1;
        }
        let mut review_needed = 0usize;
        for shot in self.ordered_shots() {
            let unapproved = !shot.is_selected_approved();
            let stale = matches!(
                self.change_impact.shot_statuses.get(&shot.id),
                Some(StaleStatus::NeedsRefresh { .. })
            );
            if unapproved || stale {
                review_needed += 1;
            }
        }
        (running, review_needed)
    }

    /// Recompute honest on-disk change impact and reflect missing/modified media in `load_errors`.
    pub fn ensure_bgm_prefilter_loaded(&mut self) {
        if self.bgm_prefilter_cache.is_empty()
            && !self.project.chapter.bgm_regions.is_empty()
            && self.project_loaded
            && !self.is_demo
        {
            self.bgm_prefilter_cache = run_bgm_prefilter_cache(&self.workspace_dir, &self.project);
        }
    }

    pub fn refresh_change_impact(&mut self) {
        self.change_impact = if self.is_demo || !self.project_loaded {
            self.project.compute_change_impact()
        } else {
            self.project.compute_change_impact_on_disk(&self.workspace_dir)
        };
        self.line_timing_violations = if self.project_loaded {
            validate_chapter_line_timings(&self.workspace_dir, &self.project)
        } else {
            Vec::new()
        };
        self.load_errors = self.base_load_errors.clone();
        if !self.is_demo && self.project_loaded {
            for missing in &self.change_impact.missing_files {
                self.load_errors
                    .push(self.i18n.tf("status.missing_file", &[("path", missing)]));
            }
        }
    }

    pub fn refresh_tier_summary(&mut self) {
        self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
    }

    /// Record any non-text mutation to `self.project` so active text-edit undo coalescing
    /// splits cleanly and NEVER reverts intervening approvals, tier changes, or background merges.
    pub(crate) fn note_non_text_mutation(&mut self) {
        self.project_mutation_gen = self.project_mutation_gen.wrapping_add(1);
        self.text_edit_session_gen = None;
    }

    pub(crate) fn reset_seam_loop_progress(&mut self) {
        self.seam_loop_revolutions = 0;
        self.seam_loop_seen_end = false;
        self.seam_loop_seen_frames.clear();
    }

    pub(crate) fn clear_seam_loop(&mut self) {
        self.seam_loop = SeamLoopMode::None;
        self.seam_loop_target = None;
        self.seam_loop_take_id = None;
        self.reset_seam_loop_progress();
    }

    /// Synchronize repair bounds, compare take, playhead, proxy window, and audio player.
    pub(crate) fn sync_shot_context(&mut self, preserve_frame: Option<u32>) {
        self.sync_shot_context_inner(preserve_frame, true);
    }

    pub(crate) fn sync_shot_context_inner(
        &mut self,
        preserve_frame: Option<u32>,
        prepare_audio: bool,
    ) {
        let preserve_audio = std::mem::take(&mut self.async_ui.preserve_live_audio_once);
        self.playing = false;
        if !preserve_audio {
            self.bgm_preview_playing = false;
            self.bgm_ui.is_chapter_mix = false;
            self.async_ui.chapter_mix_worker.cancel();
            self.audio_player.pause();
        }
        self.clear_seam_loop();
        self.anchor_before_candidates.clear();
        self.anchor_after_candidates.clear();
        self.show_anchor_picker = false;
        self.mark_toggle_end = false;
        self.proxy_prefetcher.reset();
        self.save_current_proxy_to_cache();

        let Some(shot) = self.current_shot().cloned() else {
            self.compare_take_id = None;
            self.playhead_frame = 0;
            return;
        };

        self.history.selected_shot_id = Some(shot.id.clone());
        let dur = shot.duration_frames.max(1);
        let frame = preserve_frame.unwrap_or(0).min(dur.saturating_sub(1));
        self.playhead_frame = frame;
        self.history.playhead_frame = frame;
        self.seek_sync_clock_for_local_frame(frame);

        if let Some(rep) = self.active_repair_for_shot().cloned() {
            self.history.active_repair_id = Some(rep.id.clone());
            self.defect_start = rep.defect[0].min(dur.saturating_sub(1));
            self.defect_end = rep.defect[1].clamp(self.defect_start + 1, dur);
            self.before_anchor_frame = rep.before_frame.min(self.defect_start);
            self.before_anchor_picked = true;
            self.repair_instruction = rep.instruction.clone();
            match rep.after {
                RepairAfter::KeepAfter { frame: af } => {
                    self.keep_after = true;
                    self.after_anchor_frame = af.clamp(self.defect_end, dur);
                    self.after_anchor_picked = true;
                }
                RepairAfter::RegenerateToCut { ref keyframe } => {
                    self.keep_after = false;
                    self.after_anchor_frame = dur;
                    self.after_anchor_picked = false;
                    self.selected_keyframe_path = Some(self.workspace_dir.join(&keyframe.path));
                }
            }
        } else {
            let d0 = (dur / 3).min(dur.saturating_sub(2));
            let d1 = ((dur * 2) / 3).max(d0 + 1).min(dur);
            self.defect_start = d0;
            self.defect_end = d1;
            self.before_anchor_frame = d0.saturating_sub(6);
            self.after_anchor_frame = (d1 + 6).min(dur);
            self.before_anchor_picked = false;
            self.after_anchor_picked = false;
            self.keep_after = true;
            self.repair_instruction.clear();
        }

        self.compare_take_id = shot.selected_take_id.clone().or_else(|| {
            self.project.takes.iter().find(|t| t.shot_id == shot.id).map(|t| t.id.clone())
        });
        self.request_proxy_frame_async(self.playhead_frame);
        if preserve_audio {
        } else if prepare_audio && self.playing {
            self.refresh_shot_audio_player();
        } else {
            self.audio_player.clear_source();
            self.v0.chapter_audio_loaded = false;
            self.async_ui.audio_player_dirty = true;
        }
        self.refresh_blocking_eval();
        self.request_selected_shot_first_frames_async();
        self.refresh_v0_blocking_fallback();
        self.sync_v0_script_autoscroll();
        self.record_review_position();
    }

    /// Load bounded thumbnails ONLY for the currently selected character sheet.
    pub(crate) fn refresh_selected_sheet_views(&mut self) {
        self.sheet_view_cache.clear();
        let Some(sheet) = self.current_sheet().cloned() else {
            return;
        };
        let slots = [
            (0usize, sheet.views.face.as_ref()),
            (1usize, sheet.views.front.as_ref()),
            (2usize, sheet.views.left.as_ref()),
            (3usize, sheet.views.right.as_ref()),
            (4usize, sheet.views.back.as_ref()),
        ];
        for (idx, maybe_ref) in slots {
            if let Some(fref) = maybe_ref {
                if let Some(thumb) = load_sheet_view_thumbnail(&self.workspace_dir, fref) {
                    self.sheet_view_cache.insert((sheet.id.clone(), idx), thumb);
                }
            }
        }
    }
}
