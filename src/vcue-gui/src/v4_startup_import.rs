//! Non-blocking Markdown (`.md`) plan import/creation handlers and target-bound external OS file
//! picker handlers for `WorkbenchState` (split from `v4_startup_ops.rs` to stay under 800 lines).

use crate::async_startup::{
    compute_zenity_flag, ExternalPickerTarget, MdImportOutcome, WorkspaceLoadDone,
};
use crate::state::{WorkbenchState, WorkbenchTab};
use crate::v4_demo::empty_cluster;
use crate::v4_project_actions::{next_unique_project_dir, preserve_path_verbatim};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use vcue_core::import_markdown_plan_into_project;
use vcue_gui_primitives::controls::FilePickerKind;
use vcue_job::ModelCatalog;
use vcue_model::{audit_project_tiers_with_history, ProjectHistoryV4};

impl WorkbenchState {
    /// Kick off a non-blocking Markdown (`.md`) plan import off the UI thread.
    pub(crate) fn start_async_markdown_import(&mut self, plan_path: &Path) {
        if self.v0.startup_loading {
            self.status_line = self.i18n.t("status.loading_workspace").to_string();
            return;
        }
        self.async_ui.startup_workers.md_import.cancel();
        if self.missing_project || !self.project_loaded || self.is_demo {
            let stem = plan_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("chapter");
            let base = if self.workspace_dir.is_dir() {
                self.workspace_dir.clone()
            } else {
                plan_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."))
            };
            let out_dir = next_unique_project_dir(&base, stem, "project");
            self.async_ui
                .startup_workers
                .md_import
                .request_create_new(plan_path.to_path_buf(), out_dir);
        } else {
            let fps = self.project.chapter.fps.max(1);
            self.async_ui
                .startup_workers
                .md_import
                .request_parse_for_existing(plan_path.to_path_buf(), fps);
        }
        self.status_line = self.i18n.t("status.loading_md").to_string();
    }

    /// Launch `zenity`/`kdialog` on a background thread so the VCUE window stays responsive,
    /// capturing the exact target workspace/shot/line/sheet ID at launch time.
    pub(crate) fn start_async_external_picker(
        &mut self,
        kind: FilePickerKind,
        is_folder: bool,
        start_dir: String,
    ) {
        let zenity_flag = compute_zenity_flag(
            kind,
            &start_dir,
            self.prefs.last_plan_path.as_deref(),
        );
        let target = ExternalPickerTarget {
            workspace_dir: self.workspace_dir.clone(),
            shot_id: self.current_shot().map(|s| s.id.clone()),
            line_id: self.project.lines.get(self.selected_line).map(|l| l.id.clone()),
            sheet_id: self.current_sheet().map(|s| s.id.clone()),
        };
        self.async_ui.startup_workers.ext_picker.launch(
            kind,
            is_folder,
            start_dir,
            zenity_flag,
            target,
        );
        self.status_line = self.i18n.t("status.external_picker_open").to_string();
    }

    pub(crate) fn apply_external_picker_selected(
        &mut self,
        kind: FilePickerKind,
        path: PathBuf,
        target: ExternalPickerTarget,
    ) {
        if self.file_picker.as_ref().map(|fp| fp.kind) != Some(kind) {
            return;
        }
        self.file_picker = None;
        match kind {
            FilePickerKind::ProjectFolder => {
                self.reload_workspace_dir(&path);
                return;
            }
            FilePickerKind::EpisodeFolder => {
                self.import_episode_folder(&path);
                return;
            }
            FilePickerKind::PlanMarkdown => {
                if self.v0.startup_loading {
                    self.status_line = self.i18n.t("status.loading_workspace").to_string();
                    return;
                }
                if self.project_loaded && target.workspace_dir != self.workspace_dir {
                    self.status_line = "External file selection cancelled".to_string();
                    return;
                }
                self.import_selected_path(kind, &path);
                return;
            }
            _ => {}
        }

        if !self.project_loaded || target.workspace_dir != self.workspace_dir {
            self.status_line = "External file selection cancelled".to_string();
            return;
        }

        match kind {
            FilePickerKind::VideoMp4
            | FilePickerKind::CandidateMp4
            | FilePickerKind::ShotFirstFrame
            | FilePickerKind::BlockingKeyframe
            | FilePickerKind::BlockingClipMp4 => {
                let Some(ref target_sid) = target.shot_id else {
                    return;
                };
                let Some(target_idx) = self
                    .project
                    .chapter
                    .shot_ids
                    .iter()
                    .position(|id| id == target_sid)
                else {
                    self.status_line = "External file selection cancelled".to_string();
                    return;
                };
                let cur_sid = self.current_shot().map(|s| s.id.clone());
                self.selected_shot = target_idx;
                self.import_selected_path(kind, &path);
                if cur_sid.as_deref() != Some(target_sid.as_str()) {
                    if let Some(prev_idx) = cur_sid.as_deref().and_then(|sid| {
                        self.project.chapter.shot_ids.iter().position(|id| id == sid)
                    }) {
                        self.selected_shot = prev_idx;
                        self.sync_shot_context_inner(None, false);
                    }
                }
            }
            FilePickerKind::VoiceWav => {
                let Some(ref target_lid) = target.line_id else {
                    return;
                };
                let Some(target_idx) = self.project.lines.iter().position(|l| &l.id == target_lid)
                else {
                    self.status_line = "External file selection cancelled".to_string();
                    return;
                };
                let cur_lid = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
                self.selected_line = target_idx;
                self.import_selected_path(kind, &path);
                if cur_lid.as_deref() != Some(target_lid.as_str()) {
                    if let Some(prev_idx) = cur_lid
                        .as_deref()
                        .and_then(|lid| self.project.lines.iter().position(|l| l.id == lid))
                    {
                        self.selected_line = prev_idx;
                    }
                }
            }
            FilePickerKind::KeyframePng => {
                let Some(ref target_shid) = target.sheet_id else {
                    return;
                };
                let Some(target_idx) = self
                    .project
                    .sheets
                    .iter()
                    .position(|s| &s.id == target_shid)
                else {
                    self.status_line = "External file selection cancelled".to_string();
                    return;
                };
                let cur_shid = self.current_sheet().map(|s| s.id.clone());
                self.selected_sheet = target_idx;
                self.import_selected_path(kind, &path);
                if cur_shid.as_deref() != Some(target_shid.as_str()) {
                    if let Some(prev_idx) = cur_shid
                        .as_deref()
                        .and_then(|sid| self.project.sheets.iter().position(|s| s.id == sid))
                    {
                        self.selected_sheet = prev_idx;
                    }
                }
            }
            _ => self.import_selected_path(kind, &path),
        }
    }

    pub(crate) fn handle_md_import_done(&mut self, done: MdImportOutcome) {
        match done {
            MdImportOutcome::CreatedNew {
                plan_path,
                new_dir,
                project,
                history,
                summary,
                sync_paths,
                ..
            } => {
                self.async_ui.fsync_worker.request(sync_paths);
                self.apply_created_md_project_in_memory(
                    &new_dir,
                    &plan_path,
                    project,
                    history,
                    summary,
                );
            }
            MdImportOutcome::ParsedForExisting {
                plan_path, raw_md, ..
            } => {
                self.apply_parsed_md_into_loaded_project(&plan_path, &raw_md);
            }
            MdImportOutcome::Failed { error, .. } => {
                self.status_line = self.i18n.tf("status.error", &[("message", &error)]);
            }
        }
    }

    /// Apply a newly created `.md` project directly in memory (zero redundant disk re-read
    /// and zero inline `fsync()` on the UI thread).
    pub(crate) fn apply_created_md_project_in_memory(
        &mut self,
        new_dir: &Path,
        plan_path: &Path,
        project: vcue_model::ProjectV4,
        history: ProjectHistoryV4,
        summary: vcue_core::PlanImportSummary,
    ) {
        let keep_async = self.v0.async_io_enabled;
        let done = WorkspaceLoadDone {
            req_id: 0,
            dir: new_dir.to_path_buf(),
            tier_summary: audit_project_tiers_with_history(&project, Some(&history)),
            change_impact: project.compute_change_impact(),
            project,
            history,
            project_loaded: true,
            missing_project: false,
            load_errors: Vec::new(),
            interrupted_notice: None,
            cluster: empty_cluster(),
            model_catalog: ModelCatalog::default_pre_gpu(),
            jobs: Vec::new(),
            candidate_files: Vec::new(),
            large_ws: false,
            line_audio_cache: BTreeMap::new(),
            prefilter_cache: BTreeMap::new(),
            bgm_prefilter_cache: BTreeMap::new(),
            remarks_items: Vec::new(),
            remarks_lico_session: None,
            project_disk_stamp: None,
            project_disk_sha: None,
            remarks_disk_stamp: None,
        };
        self.apply_workspace_load_done(done);
        self.sync_disk_watch_stamps();
        self.v0.async_io_enabled = keep_async;
        self.record_recent_plan(plan_path);
        self.active_tab = WorkbenchTab::Main;
        self.selected_shot = 0;
        self.selected_line = 0;
        self.shot_scroll = 0;
        self.line_scroll = 0;
        let (s_shots, s_chars, s_lines, s_dir) = (
            summary.shots_imported.to_string(),
            summary.characters_imported.to_string(),
            summary.lines_imported.to_string(),
            new_dir.display().to_string(),
        );
        self.status_line = self.i18n.tf(
            "status.plan_created",
            &[
                ("shots", &s_shots),
                ("chars", &s_chars),
                ("lines", &s_lines),
                ("dir", &s_dir),
            ],
        );
    }

    /// Merge validated Markdown text into the currently loaded project without blocking the UI
    /// thread on large-workspace WAV scans or eager character sheet PNG decodes.
    pub(crate) fn apply_parsed_md_into_loaded_project(&mut self, plan_path: &Path, raw: &str) {
        // Flush/blur any in-progress text input BEFORE merging `.md` so subsequent keystrokes
        // never target an off-screen shot and uncommitted edits are cleanly preserved.
        if self.focused_text_input.is_some() || self.ime_preedit.is_some() {
            self.action_blur_text_input();
        }
        let prev_shot_id = self.current_shot().map(|s| s.id.clone());
        let prev_line_id = self.project.lines.get(self.selected_line).map(|l| l.id.clone());
        let prev_sheet_id = self.current_sheet().map(|s| s.id.clone());
        let prev_playhead = self.playhead_frame;

        // Pull any externally added takes/candidates from disk BEFORE merging `.md` so a
        // workspace that had 0 takes in memory never runs `replace_clean` over new disk takes.
        let _ = self.poll_external_disk_changes();
        match import_markdown_plan_into_project(&mut self.project, &mut self.history, raw) {
            Ok(summary) => {
                let kept_plan = preserve_path_verbatim(plan_path);
                self.history.source_plan_path = Some(kept_plan.to_string_lossy().into_owned());
                self.record_recent_plan(&kept_plan);
                self.note_non_text_mutation();
                let mut kept_playhead = 0u32;
                if let Some(idx) = prev_shot_id
                    .as_deref()
                    .and_then(|sid| self.project.chapter.shot_ids.iter().position(|id| id == sid))
                {
                    self.selected_shot = idx;
                    kept_playhead = prev_playhead;
                } else {
                    self.selected_shot = 0;
                    self.shot_scroll = 0;
                }
                if let Some(idx) = prev_line_id
                    .as_deref()
                    .and_then(|lid| self.project.lines.iter().position(|l| l.id == lid))
                {
                    self.selected_line = idx;
                } else {
                    self.selected_line = 0;
                    self.line_scroll = 0;
                }
                if let Some(idx) = prev_sheet_id
                    .as_deref()
                    .and_then(|sid| self.project.sheets.iter().position(|s| s.id == sid))
                {
                    self.selected_sheet = idx;
                } else {
                    self.selected_sheet = 0;
                }

                // Never scan 200+ MiB of WAVs synchronously on large workspaces!
                let large_ws = self.is_large_media_workspace();
                if large_ws {
                    self.line_audio_cache.clear();
                    self.prefilter_cache.clear();
                    self.bgm_prefilter_cache.clear();
                } else {
                    self.line_audio_cache =
                        crate::workspace::build_line_audio_cache(&self.workspace_dir, &self.project);
                    self.prefilter_cache =
                        crate::workspace::run_line_prefilter_cache(&self.workspace_dir, &self.project);
                    self.bgm_prefilter_cache =
                        crate::workspace::run_bgm_prefilter_cache(&self.workspace_dir, &self.project);
                }

                self.refresh_tier_summary();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.sync_shot_context_inner(Some(kept_playhead), false);
                if self.active_tab == WorkbenchTab::Characters {
                    self.refresh_selected_sheet_views();
                }
                if large_ws || self.v0.async_io_enabled {
                    self.request_v0_waveform_async();
                } else {
                    self.ensure_v0_waveform_cached();
                }

                let s_shots = summary.shots_imported.to_string();
                let s_lines = summary.lines_imported.to_string();
                self.status_line = self.i18n.tf(
                    "status.plan_imported",
                    &[("shots", &s_shots), ("lines", &s_lines)],
                );
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }
}
