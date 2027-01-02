//! Non-blocking startup, async chapter waveform loading, async Markdown (`.md`) plan import,
//! and async external file picker wiring for `WorkbenchState`.

use crate::async_startup::{ExternalPickerOutcome, WorkspaceLoadDone};
use crate::state::{WorkbenchState, WorkbenchTab};
use crate::state_types::{
    BgmUiState, BlockingUiState, RemarksUiState, SeamLoopMode, TextCursorState, V0MainState,
};
use crate::v4_demo::{empty_cluster, empty_project};
use crate::v4_review_actions::ReviewPlayerState;
use crate::v4_text_input::init_i18n_and_prefs;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vcue_audio::{AudioSinkBackend, AudioSyncClock, ChapterAudioPlayer};
use vcue_core::normalize_lico_session_name;
use vcue_gui_primitives::{
    controls::{Action, FilePickerKind, TextInputTarget},
    theme::Choice,
};
use vcue_job::ModelCatalog;
use vcue_memguard::Limits;
use vcue_model::{
    audit_project_tiers_with_history, ProjectHistoryV4, PROJECT_V4_FILENAME,
};

const V0_ASYNC_WAVEFORM_BUCKETS: usize = 960;

impl WorkbenchState {
    /// Construct a lightweight, immediately-paintable `WorkbenchState` whose heavy workspace
    /// JSON / remarks / media-size / waveform disk reads run off the UI thread so the OS
    /// window opens and responds immediately even on cold/busy HDDs.
    pub fn new_loading_workspace(
        workspace_dir: Option<&Path>,
        lang_override: Option<&str>,
    ) -> Self {
        let dir = workspace_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let (i18n, prefs) = init_i18n_and_prefs(&dir, lang_override);
        let project = empty_project();
        let history = ProjectHistoryV4::new();
        let change_impact = project.compute_change_impact();
        let tier_summary = audit_project_tiers_with_history(&project, Some(&history));
        let sync_clock = AudioSyncClock::new(24.0, 48_000).unwrap();
        let audio_player = ChapterAudioPlayer::new_auto(24);
        let status_line = i18n.t("status.loading_workspace").to_string();
        let auto_saved_note = i18n.t("status.loading").to_string();

        let mut state = Self {
            workspace_dir: dir.clone(),
            is_demo: false,
            project_loaded: false,
            missing_project: false,
            i18n,
            prefs,
            load_errors: Vec::new(),
            project,
            history,
            change_impact,
            line_timing_violations: Vec::new(),
            model_catalog: ModelCatalog::default_pre_gpu(),
            tier_summary,
            active_tab: WorkbenchTab::Main,
            show_diagnostics: false,
            show_anchor_picker: false,
            theme_choice: Choice::Dark,
            selected_shot: 0,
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
            candidate_files: Vec::new(),
            candidate_scroll: 0,
            compare_take_id: None,
            proxy_window: None,
            proxy_take_id: None,
            proxy_in_frame: 0,
            proxy_cache: Vec::new(),
            proxy_prefetcher: crate::bg_worker::ProxyPrefetcher::new(),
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
            jobs: Vec::new(),
            cluster: empty_cluster(),
            export_summary: None,
            last_dry_run_tickets: 0,
            dirty: false,
            auto_saved_note,
            status_line,
            limits: Limits::default(),
            rss_kib: 0,
            objects_ui: crate::objects_state::ObjectsUiState::new(),
            blocking_ui: BlockingUiState::new(None),
            review: ReviewPlayerState::new(),
            bgm_preview_candidate_id: None,
            bgm_preview_pos_sec: 0.0,
            bgm_preview_dur_sec: 0.0,
            bgm_preview_playing: false,
            bgm_ui: BgmUiState::default(),
            remarks: RemarksUiState::default(),
            v0: V0MainState::default(),
            ux_keys: crate::click_hints::ShortcutUiState::default(),
            diag_advisor: crate::diag_advisor::DiagAdvisorCache::default(),
        };
        state.blocking_ui = BlockingUiState::new(state.prefs.blender_bin.as_deref());
        state.v0.async_io_enabled = true;
        state.v0.startup_loading = true;
        state.async_ui.startup_workers.workspace_load.request(dir);
        state
    }

    pub fn set_async_io_enabled(&mut self, enabled: bool) {
        self.v0.async_io_enabled = enabled;
    }

    pub fn is_startup_loading(&self) -> bool {
        self.v0.startup_loading || self.async_ui.startup_workers.workspace_load.is_busy()
    }

    pub fn is_md_import_busy(&self) -> bool {
        self.async_ui.startup_workers.md_import.is_busy()
    }

    pub fn is_waveform_loading(&self) -> bool {
        self.async_ui.startup_workers.waveform.is_busy()
    }

    pub fn is_ext_picker_busy(&self) -> bool {
        self.async_ui.startup_workers.ext_picker.is_busy()
    }

    pub fn set_startup_test_delay(&self, delay: Duration) {
        self.async_ui
            .startup_workers
            .workspace_load
            .set_test_delay(delay);
    }

    pub fn set_startup_post_read_delay(&self, delay: Duration) {
        self.async_ui
            .startup_workers
            .workspace_load
            .set_post_read_delay(delay);
    }

    pub fn set_waveform_test_delay(&self, delay: Duration) {
        self.async_ui
            .startup_workers
            .waveform
            .set_test_delay(delay);
    }

    pub fn set_md_import_test_delay(&self, delay: Duration) {
        self.async_ui
            .startup_workers
            .md_import
            .set_test_delay(delay);
    }

    /// Trigger non-blocking background computation of the chapter waveform summary
    /// (avoiding synchronous 114-WAV HDD scans on the interactive UI thread).
    pub(crate) fn request_v0_waveform_async(&mut self) {
        if !self.project_loaded {
            return;
        }
        if self.v0.waveform_cache_gen == Some(self.project_mutation_gen)
            && !self.v0.waveform.peaks.is_empty()
        {
            return;
        }
        self.async_ui.startup_workers.waveform.request(
            self.workspace_dir.clone(),
            self.project.clone(),
            self.project_mutation_gen,
            V0_ASYNC_WAVEFORM_BUCKETS,
        );
    }

    /// Actions allowed while `startup_loading` is true (blocks saves, edits, `.md` imports,
    /// and selection mutations so a half-loaded workspace can never overwrite `vcue_project.json`
    /// or spawn a rogue folder while an existing workspace is still loading).
    pub(crate) fn allows_action_during_startup_loading(action: &Action) -> bool {
        matches!(
            action,
            Action::Quit
                | Action::ForceQuit
                | Action::ToggleTheme
                | Action::ToggleCinemaSubtitle
                | Action::ToggleDiagnostics
                | Action::CycleLanguage
                | Action::OpenProjectFolder
                | Action::OpenRecentProject(_)
                | Action::OpenFilePicker(FilePickerKind::ProjectFolder)
                | Action::CloseFilePicker
                | Action::PickBrowserFile(_)
                | Action::LaunchExternalFilePicker
                | Action::BrowsePickerDir(_)
                | Action::BrowsePickerParent
                | Action::BrowsePickerHome
                | Action::BrowsePickerWorkspace
                | Action::ConfirmPickerFolder
                | Action::ScrollPicker(_)
                | Action::CancelActive
        )
    }

    /// Kick off a non-blocking workspace reload (cancelling any stale startup/md/thumbnail loads).
    pub(crate) fn request_workspace_load_async(&mut self, new_dir: &Path) {
        self.async_ui.startup_workers.workspace_load.cancel();
        self.async_ui.startup_workers.md_import.cancel();
        self.async_ui.startup_workers.waveform.cancel();
        self.async_ui.startup_workers.ext_picker.cancel();
        self.async_ui.impact_worker.cancel();
        self.async_ui.first_frame_worker.cancel();
        self.file_picker = None;
        self.v0.initial_launch_tab = None;
        self.v0.startup_loading = true;
        self.status_line = self.i18n.t("status.loading_workspace").to_string();
        self.async_ui
            .startup_workers
            .workspace_load
            .request(new_dir.to_path_buf());
    }

    /// Poll all 4 startup/import/waveform/picker workers; returns `true` when UI should redraw.
    pub(crate) fn poll_startup_workers(&mut self) -> bool {
        let mut changed = false;

        if let Some(done) = self
            .async_ui
            .startup_workers
            .workspace_load
            .try_recv_latest()
        {
            if done.req_id == self.async_ui.startup_workers.workspace_load.current_req_id() {
                self.apply_workspace_load_done(done);
                changed = true;
            }
        }

        if let Some(done) = self.async_ui.startup_workers.waveform.try_recv_latest() {
            if done.req_id == self.async_ui.startup_workers.waveform.current_req_id()
                && done.workspace_dir == self.workspace_dir
                && self.project_loaded
            {
                if done.mutation_gen == self.project_mutation_gen {
                    self.v0.waveform = done.waveform;
                    self.v0.waveform_cache_gen = Some(done.mutation_gen);
                    changed = true;
                } else {
                    self.request_v0_waveform_async();
                }
            }
        }

        if let Some(done) = self.async_ui.startup_workers.md_import.try_recv_latest() {
            if done.req_id() == self.async_ui.startup_workers.md_import.current_req_id() {
                self.handle_md_import_done(done);
                changed = true;
            }
        }

        if let Some(done) = self.async_ui.startup_workers.ext_picker.try_recv_latest() {
            if done.req_id() == self.async_ui.startup_workers.ext_picker.current_req_id() {
                match done {
                    ExternalPickerOutcome::Selected {
                        kind, path, target, ..
                    } => self.apply_external_picker_selected(kind, path, target),
                    ExternalPickerOutcome::Cancelled { .. } => {
                        self.status_line = "External file selection cancelled".to_string();
                    }
                    ExternalPickerOutcome::Unavailable { .. } => {
                        self.status_line =
                            "System dialog (zenity/kdialog) unavailable - use the built-in browser"
                                .to_string();
                    }
                }
                changed = true;
            }
        }

        changed
    }

    pub(crate) fn apply_workspace_load_done(&mut self, mut done: WorkspaceLoadDone) {
        self.v0.startup_loading = false;
        let keep_async = self.v0.async_io_enabled;
        let launch_tab = self.v0.initial_launch_tab.take().or_else(|| {
            (!self.project_loaded && self.active_tab != WorkbenchTab::Main)
                .then_some(self.active_tab)
        });

        self.cancel_active_bg_job();
        self.async_ui.lico_verify_worker.cancel();
        self.async_ui.lico_sessions_worker.cancel();
        self.async_ui.chapter_mix_worker.cancel();
        self.async_ui.impact_worker.cancel();
        self.async_ui.first_frame_worker.cancel();
        self.async_ui.startup_workers.waveform.cancel();
        self.bg_job = None;
        self.playing = false;
        self.audio_player.clear_source();
        self.clear_seam_loop();
        self.proxy_prefetcher.reset();
        self.proxy_cache.clear();
        self.proxy_window = None;
        self.proxy_take_id = None;
        self.take_hash_cache.clear();
        // Keep a ProjectFolder picker opened by the user while the workspace was loading.
        if !self
            .file_picker
            .as_ref()
            .is_some_and(|fp| fp.kind == FilePickerKind::ProjectFolder)
        {
            self.file_picker = None;
            self.async_ui.startup_workers.ext_picker.cancel();
        }
        self.focused_text_input = None;
        self.ime_preedit = None;
        self.text_cursor.reset_active();
        self.show_anchor_picker = false;
        self.export_summary = None;
        self.last_dry_run_tickets = 0;
        self.review.reset_for_workspace();
        self.v0.reset_for_workspace();
        self.v0.async_io_enabled = keep_async;
        self.async_ui.fsync_status_line_text = None;

        if let Some(ref note) = done.interrupted_notice {
            done.load_errors
                .push(self.i18n.tf("status.interrupted_job", &[("note", note)]));
        }

        let was_null_audio = self.audio_player.state().backend == AudioSinkBackend::NullHeadless;
        self.workspace_dir = done.dir.clone();
        self.is_demo = false;
        self.project = done.project;
        self.history = done.history;
        self.project_loaded = done.project_loaded;
        self.missing_project = done.missing_project;
        self.base_load_errors = done.load_errors.clone();
        self.load_errors = done.load_errors;
        self.cluster = done.cluster;
        self.model_catalog = done.model_catalog;
        self.reset_diag_advisor_for_workspace();
        if self.v0.async_io_enabled && !self.is_demo {
            self.request_diag_advisor_probe_async();
        }
        self.tier_summary = done.tier_summary;
        self.jobs = done.jobs;
        self.candidate_files = done.candidate_files;
        self.line_audio_cache = done.line_audio_cache;
        self.prefilter_cache = done.prefilter_cache;
        self.bgm_prefilter_cache = done.bgm_prefilter_cache;
        self.change_impact = done.change_impact;
        self.sheet_view_cache.clear();
        self.first_frame_cache.clear();
        self.line_timing_violations.clear();

        let fps_u32 = self.project.chapter.fps.max(1);
        self.sync_clock = AudioSyncClock::new(fps_u32 as f64, 48_000)
            .unwrap_or_else(|_| AudioSyncClock::new(24.0, 48_000).unwrap());
        self.audio_player = if was_null_audio {
            ChapterAudioPlayer::new_null(fps_u32)
        } else {
            ChapterAudioPlayer::new_auto(fps_u32)
        };
        self.audio_player.set_muted(self.audio_muted);

        self.selected_shot = self
            .history
            .selected_shot_id
            .as_deref()
            .and_then(|sid| self.project.chapter.shot_ids.iter().position(|id| id == sid))
            .unwrap_or(0);
        self.selected_line = 0;
        self.selected_sheet = 0;
        self.selected_view_angle = 0;
        self.shot_scroll = 0;
        self.line_scroll = 0;
        self.candidate_scroll = 0;
        self.blocking_ui.shot_scroll = 0;
        self.blocking_ui.blender_probed = false;
        self.blocking_ui.reset_set_ref_viewer();
        self.objects_ui.reset();
        self.dirty = false;
        self.note_non_text_mutation();

        self.remarks.reset_for_workspace();
        if self.project_loaded {
            self.v0.cached_large_ws = Some(done.large_ws);
            self.v0.project_disk_stamp = done.project_disk_stamp;
            self.v0.last_saved_project_sha = done.project_disk_sha;
            self.v0.last_saved_project_snapshot = Some(self.project.clone());
            self.v0.remarks_disk_stamp = done.remarks_disk_stamp;
            self.v0.last_watch_poll = Some(std::time::Instant::now());
            self.remarks.items = done.remarks_items;
            let sess = done
                .remarks_lico_session
                .as_deref()
                .and_then(normalize_lico_session_name);
            self.remarks.lico_session = sess.clone();
            if self.focused_text_input != Some(TextInputTarget::LicoSessionInput) {
                self.remarks.lico_session_input = sess.unwrap_or_default();
            }
            self.record_recent_project(&done.dir);
            let target_tab = launch_tab.unwrap_or(WorkbenchTab::Main);
            self.active_tab = target_tab;
            self.apply_initial_tab_defaults(target_tab);
            self.auto_saved_note = self.i18n.t("status.autosaved").to_string();
            let shots_s = self.project.chapter.shot_ids.len().to_string();
            let takes_s = self.project.takes.len().to_string();
            self.status_line = if let Some(ref note) = done.interrupted_notice {
                format!(
                    "{} ({} | {} shots)",
                    self.i18n.tf("status.interrupted_job", &[("note", note)]),
                    self.project.chapter.title,
                    shots_s
                )
            } else {
                self.i18n.tf(
                    "status.workspace_loaded",
                    &[
                        ("title", &self.project.chapter.title),
                        ("shots", &shots_s),
                        ("takes", &takes_s),
                    ],
                )
            };
            if done.large_ws {
                self.refresh_change_impact_async();
            } else {
                self.refresh_change_impact();
            }
            let restored = self.history.playhead_frame;
            self.sync_shot_context_inner(Some(restored), false);
            self.record_persisted_watch_position();
            if self.active_tab == WorkbenchTab::Characters {
                self.refresh_selected_sheet_views();
            } else if self.active_tab == WorkbenchTab::Objects {
                self.objects_ui.sync_from_project(&self.project);
                self.ensure_active_object_ref_thumb_loaded();
            } else if self.active_tab == WorkbenchTab::Blocking {
                self.refresh_blocking_eval();
                self.ensure_blender_probed();
            } else if self.active_tab == WorkbenchTab::Chapter {
                self.sync_plan_scroll_to_selected();
            } else if self.active_tab == WorkbenchTab::Video {
                self.refresh_review_fallback_first_frame();
                self.refresh_v0_blocking_fallback();
            } else if matches!(self.active_tab, WorkbenchTab::Sound | WorkbenchTab::Export) {
                self.ensure_audio_caches_loaded();
            }
            self.request_v0_waveform_async();
            self.sync_v0_script_autoscroll();
        } else if self.missing_project {
            self.auto_saved_note = self.i18n.t("status.no_project_note").to_string();
            self.status_line = self.i18n.t("status.welcome_ready").to_string();
        } else {
            self.auto_saved_note = self.i18n.t("status.save_blocked_note").to_string();
            let err_s = self
                .load_errors
                .first()
                .cloned()
                .unwrap_or_else(|| PROJECT_V4_FILENAME.to_string());
            self.status_line = self.i18n.tf("status.error", &[("message", &err_s)]);
        }
    }
}
