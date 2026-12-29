//! Zero-CLI project management, Markdown chapter plan import, episode folder import,
//! live workspace switching, language pack cycling, workflow stepping, and Shot/Line/Character
//! CRUD actions with full persistent Undo/Redo support.

use crate::state::{WorkbenchState, WorkbenchTab};
use crate::v4_text_input::{should_record_recent_path, should_use_user_prefs};
use crate::v4_demo::{
    demo_cluster, demo_history, demo_jobs, demo_project, empty_cluster, empty_project,
};
use crate::workspace::{
    build_line_audio_cache, cancel_job_file, load_or_init_model_catalog, load_real_jobs,
    retry_job_file, run_bgm_prefilter_cache, run_line_prefilter_cache, scan_candidate_videos,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use vcue_audio::{AudioSinkBackend, AudioSyncClock, ChapterAudioPlayer};
use vcue_core::{
    add_character_sheet_to_project, add_line_to_project, add_shot_to_project,
    adjust_shot_duration, create_blank_v4_project, create_project_from_markdown_plan,
    delete_line_from_project, delete_shot_from_project, import_director_to_v4,
    import_markdown_plan_into_project, load_v4_workspace_recovering_history, move_shot_in_project,
    validate_chapter_line_timings,
};
use vcue_job::ModelCatalog;
use vcue_model::{
    audit_project_tiers_with_history, load_json, ComputeClusterConfig, ProjectHistoryV4,
    QualityTier, PROJECT_V4_FILENAME,
};

fn sanitize_dir_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if ch.is_whitespace() || ch == '.' {
            if !out.ends_with('_') {
                out.push('_');
            }
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn next_unique_project_dir(base_dir: &Path, stem: &str, suffix: &str) -> PathBuf {
    let clean = sanitize_dir_stem(stem, "vcue");
    let first = base_dir.join(format!("{clean}_{suffix}"));
    if !first.join(PROJECT_V4_FILENAME).exists() && !first.exists() {
        return first;
    }
    let mut n = 2usize;
    loop {
        let cand = base_dir.join(format!("{clean}_{suffix}_{n}"));
        if !cand.join(PROJECT_V4_FILENAME).exists() && !cand.exists() {
            return cand;
        }
        n += 1;
    }
}

pub(crate) fn preserve_path_verbatim(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

impl WorkbenchState {
    pub(crate) fn save_prefs_best_effort(&self) {
        if should_use_user_prefs() {
            let _ = self.prefs.save();
        }
    }

    pub(crate) fn record_recent_project(&mut self, dir: &Path) {
        if should_record_recent_path(dir) {
            self.prefs.record_recent(dir);
            let nav_dir = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(dir);
            self.prefs.record_project_dir(nav_dir);
            self.save_prefs_best_effort();
        }
    }

    pub(crate) fn record_project_dir(&mut self, dir: &Path) {
        if should_record_recent_path(dir) {
            self.prefs.record_project_dir(dir);
            self.save_prefs_best_effort();
        }
    }

    pub(crate) fn record_recent_plan(&mut self, plan_path: &Path) {
        let kept = preserve_path_verbatim(plan_path);
        if should_record_recent_path(&kept) {
            self.prefs.record_recent_plan(&kept);
            self.save_prefs_best_effort();
        }
    }

    pub(crate) fn record_external_media_dir(&mut self, src: &Path) {
        if src.starts_with(&self.workspace_dir) {
            return;
        }
        let canon_ws = fs::canonicalize(&self.workspace_dir).unwrap_or_else(|_| self.workspace_dir.clone());
        let canon_src = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
        if canon_src.starts_with(&canon_ws) {
            return;
        }
        if let Some(parent) = src.parent().filter(|p| !p.as_os_str().is_empty()) {
            let kept = preserve_path_verbatim(parent);
            if should_record_recent_path(&kept) {
                self.prefs.record_media_dir(&kept);
                self.save_prefs_best_effort();
            }
        }
    }

    pub(crate) fn action_cycle_language(&mut self) {
        let code = self.i18n.cycle_language();
        self.prefs.lang = code;
        self.save_prefs_best_effort();
        if self.is_demo {
            self.auto_saved_note = self.i18n.t("status.demo_save_disabled").to_string();
        } else if self.missing_project {
            self.auto_saved_note = self.i18n.t("status.no_project_note").to_string();
        } else if !self.project_loaded {
            self.auto_saved_note = self.i18n.t("status.save_blocked_note").to_string();
        } else {
            self.auto_saved_note = self.i18n.t("status.autosaved").to_string();
        }
        let lbl = self.i18n.active_label().to_string();
        self.status_line = self.i18n.tf("status.language_changed", &[("label", &lbl)]);
    }

    /// Reload workspace state live from `new_dir` while preserving i18n, prefs, theme, and
    /// headless audio backend setting.
    pub(crate) fn reload_workspace_dir(&mut self, new_dir: &Path) {
        self.cancel_active_bg_job();
        self.async_ui.lico_verify_worker.cancel();
        self.async_ui.chapter_mix_worker.cancel();
        self.bg_job = None;
        self.playing = false;
        self.audio_player.clear_source();
        self.clear_seam_loop();
        self.proxy_prefetcher.reset();
        self.proxy_cache.clear();
        self.proxy_window = None;
        self.proxy_take_id = None;
        self.take_hash_cache.clear();
        self.file_picker = None;
        self.focused_text_input = None;
        self.ime_preedit = None;
        self.text_cursor.reset_active();
        self.show_anchor_picker = false;
        self.export_summary = None;
        self.last_dry_run_tickets = 0;
        self.review.reset_for_workspace();
        self.v0.reset_for_workspace();

        let was_null_audio = self.audio_player.state().backend == AudioSinkBackend::NullHeadless;
        let dir = new_dir.to_path_buf();
        self.workspace_dir = dir.clone();
        self.is_demo = false;

        let exists = dir.join(PROJECT_V4_FILENAME).exists();
        let mut load_errors = Vec::new();
        let (project, history, project_loaded, missing_project) = if !exists {
            (empty_project(), ProjectHistoryV4::new(), false, true)
        } else {
            match load_v4_workspace_recovering_history(&dir) {
                Ok((p, mut h, hist_warn)) => {
                    if let Some(w) = hist_warn {
                        load_errors.push(w);
                    }
                    if let Some(note) = h.interrupted_job_note.take() {
                        load_errors
                            .push(self.i18n.tf("status.interrupted_job", &[("note", &note)]));
                    }
                    (p, h, true, false)
                }
                Err(e) => {
                    load_errors.push(format!("Failed to load {PROJECT_V4_FILENAME}: {e}"));
                    (empty_project(), ProjectHistoryV4::new(), false, false)
                }
            }
        };

        self.project = project;
        self.history = history;
        self.project_loaded = project_loaded;
        self.missing_project = missing_project;
        self.base_load_errors = load_errors.clone();
        self.load_errors = load_errors;
        self.cluster = load_json::<ComputeClusterConfig>(dir.join("vcue_cluster.json"))
            .unwrap_or_else(|_| empty_cluster());
        self.model_catalog = load_or_init_model_catalog(&dir);
        self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
        self.jobs = load_real_jobs(&dir);
        self.candidate_files = scan_candidate_videos(&dir);
        let large_ws = project_loaded && self.is_large_media_workspace();
        self.line_audio_cache = if project_loaded && !large_ws { build_line_audio_cache(&dir, &self.project) } else { BTreeMap::new() };
        self.prefilter_cache = if project_loaded && !large_ws { run_line_prefilter_cache(&dir, &self.project) } else { BTreeMap::new() };
        self.bgm_prefilter_cache = if project_loaded && !large_ws { run_bgm_prefilter_cache(&dir, &self.project) } else { BTreeMap::new() };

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
        self.dirty = false;
        self.note_non_text_mutation();

        if project_loaded {
            self.record_recent_project(&dir);
            self.auto_saved_note = self.i18n.t("status.autosaved").to_string();
            let path_s = dir.display().to_string();
            self.status_line = self.i18n.tf("status.project_opened", &[("path", &path_s)]);
            self.active_tab = WorkbenchTab::Main;
            self.refresh_change_impact_async();
            let restored = self.history.playhead_frame;
            self.sync_shot_context_inner(Some(restored), !large_ws);
            self.refresh_selected_sheet_views();
            self.reset_bgm_and_remarks_for_workspace();
            self.ensure_v0_waveform_cached();
            self.sync_v0_script_autoscroll();
            self.sync_disk_watch_stamps();
        } else if missing_project {
            self.auto_saved_note = self.i18n.t("status.no_project_note").to_string();
            self.status_line = self.i18n.t("status.welcome_ready").to_string();
            self.change_impact = self.project.compute_change_impact();
            self.line_timing_violations.clear();
        } else {
            self.auto_saved_note = self.i18n.t("status.save_blocked_note").to_string();
            let err_s = self
                .load_errors
                .first()
                .cloned()
                .unwrap_or_else(|| PROJECT_V4_FILENAME.to_string());
            self.status_line = self.i18n.tf("status.error", &[("message", &err_s)]);
            self.change_impact = self.project.compute_change_impact();
            self.line_timing_violations.clear();
        }
    }

    pub(crate) fn action_new_blank_project(&mut self) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let out_dir = next_unique_project_dir(&self.workspace_dir, "vcue_project", &ts.to_string());
        match create_blank_v4_project(&out_dir, "Untitled Chapter") {
            Ok(_) => {
                self.reload_workspace_dir(&out_dir);
                let dir_s = out_dir.display().to_string();
                self.status_line = self.i18n.tf("status.blank_created", &[("dir", &dir_s)]);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_open_demo_mode(&mut self) {
        self.cancel_active_bg_job();
        self.async_ui.lico_verify_worker.cancel();
        self.async_ui.chapter_mix_worker.cancel();
        self.bg_job = None;
        self.playing = false;
        self.audio_player.clear_source();
        self.clear_seam_loop();
        self.proxy_prefetcher.reset();
        self.proxy_cache.clear();
        self.proxy_window = None;
        self.proxy_take_id = None;
        self.file_picker = None;
        self.focused_text_input = None;
        self.ime_preedit = None;
        self.text_cursor.reset_active();

        let was_null = self.audio_player.state().backend == AudioSinkBackend::NullHeadless;
        self.is_demo = true;
        self.project_loaded = true;
        self.missing_project = false;
        self.load_errors.clear();
        self.base_load_errors.clear();
        self.project = demo_project();
        self.history = demo_history();
        self.model_catalog = ModelCatalog::default_pre_gpu();
        self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
        self.jobs = demo_jobs();
        self.cluster = demo_cluster();
        self.line_audio_cache.clear();
        self.prefilter_cache.clear();
        self.bgm_prefilter_cache.clear();
        self.sheet_view_cache.clear();
        self.change_impact = self.project.compute_change_impact();
        self.line_timing_violations =
            validate_chapter_line_timings(&self.workspace_dir, &self.project);
        let fps_u32 = self.project.chapter.fps.max(1);
        self.audio_player = if was_null {
            ChapterAudioPlayer::new_null(fps_u32)
        } else {
            ChapterAudioPlayer::new_auto(fps_u32)
        };
        self.selected_shot = self
            .history
            .selected_shot_id
            .as_deref()
            .and_then(|sid| self.project.chapter.shot_ids.iter().position(|id| id == sid))
            .unwrap_or(0);
        self.selected_line = 0;
        self.selected_sheet = 0;
        self.shot_scroll = 0;
        self.line_scroll = 0;
        self.active_tab = WorkbenchTab::Main;
        self.review.reset_for_workspace();
        self.v0.reset_for_workspace();
        self.dirty = false;
        self.auto_saved_note = self.i18n.t("status.demo_save_disabled").to_string();
        self.status_line = self.i18n.t("status.demo_loaded").to_string();
        let restored = self.history.playhead_frame;
        self.sync_shot_context(Some(restored));
        self.ensure_v0_waveform_cached();
        self.sync_v0_script_autoscroll();
    }

    pub(crate) fn action_open_recent_project(&mut self, idx: usize) {
        let Some(raw) = self.prefs.recent_projects.get(idx).cloned() else {
            return;
        };
        let path = PathBuf::from(&raw);
        if !path.is_dir() || !path.join(PROJECT_V4_FILENAME).is_file() {
            let msg = format!("Recent project not found: {raw}");
            self.status_line = self.i18n.tf("status.error", &[("message", &msg)]);
            return;
        }
        self.reload_workspace_dir(&path);
    }

    /// Import a structured Markdown chapter plan (such as Genesis Chapter 9 v3.1).
    /// - From Start Screen (`missing_project` or unloaded/demo): creates a fresh project folder
    ///   without ever overwriting existing projects and switches live into it.
    /// - Inside a loaded project: imports into the current project with Undo snapshot support.
    pub(crate) fn import_markdown_plan_file(&mut self, plan_path: &Path) {
        if !plan_path.is_file() {
            let msg = format!("Plan file not found: {}", plan_path.display());
            self.status_line = self.i18n.tf("status.error", &[("message", &msg)]);
            return;
        }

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
            let new_dir = next_unique_project_dir(&base, stem, "project");
            match create_project_from_markdown_plan(plan_path, &new_dir) {
                Ok((_proj, _hist, summary)) => {
                    self.reload_workspace_dir(&new_dir);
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
                        &[("shots", &s_shots), ("chars", &s_chars), ("lines", &s_lines), ("dir", &s_dir)],
                    );
                }
                Err(e) => {
                    self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
                }
            }
            return;
        }

        let raw = match fs::read_to_string(plan_path) {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("Failed to read {}: {e}", plan_path.display());
                self.status_line = self.i18n.tf("status.error", &[("message", &msg)]);
                return;
            }
        };
        match import_markdown_plan_into_project(&mut self.project, &mut self.history, &raw) {
            Ok(summary) => {
                let kept_plan = preserve_path_verbatim(plan_path);
                self.history.source_plan_path = Some(kept_plan.to_string_lossy().into_owned());
                self.record_recent_plan(&kept_plan);
                self.note_non_text_mutation();
                self.selected_shot = 0;
                self.selected_line = 0;
                self.selected_sheet = 0;
                self.shot_scroll = 0;
                self.line_scroll = 0;
                self.line_audio_cache =
                    build_line_audio_cache(&self.workspace_dir, &self.project);
                self.prefilter_cache =
                    run_line_prefilter_cache(&self.workspace_dir, &self.project);
                self.bgm_prefilter_cache =
                    run_bgm_prefilter_cache(&self.workspace_dir, &self.project);
                self.refresh_tier_summary();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.sync_shot_context(Some(0));
                self.refresh_selected_sheet_views();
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

    pub(crate) fn import_episode_folder(&mut self, src_dir: &Path) {
        if !src_dir.is_dir() {
            let msg = format!("Folder not found: {}", src_dir.display());
            self.status_line = self.i18n.tf("status.error", &[("message", &msg)]);
            return;
        }
        if src_dir.join(PROJECT_V4_FILENAME).is_file() {
            self.reload_workspace_dir(src_dir);
            return;
        }

        let name = src_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("episode");
        let out_dir = next_unique_project_dir(&self.workspace_dir, name, "vcue");

        // Case 1: Director episode layout (<director_root>/episodes/<episode_id>)
        if let Some(parent) = src_dir.parent() {
            let is_episodes_dir = parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "episodes");
            if is_episodes_dir {
                if let Some(director_root) = parent.parent() {
                    match import_director_to_v4(director_root, name, &out_dir) {
                        Ok(rep) => {
                            let nav = src_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(src_dir);
                            self.record_project_dir(nav);
                            self.reload_workspace_dir(&out_dir);
                            let (s_shots, s_lines, s_dir) = (rep.shots_count.to_string(), rep.lines_count.to_string(), out_dir.display().to_string());
                            self.status_line = self.i18n.tf(
                                "status.episode_imported",
                                &[("shots", &s_shots), ("lines", &s_lines), ("dir", &s_dir)],
                            );
                            return;
                        }
                        Err(e) => {
                            self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
                            return;
                        }
                    }
                }
            }
        }

        // Case 2: Folder containing a Markdown chapter plan (.md)
        let mut md_files: Vec<PathBuf> = fs::read_dir(src_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            })
            .collect();
        md_files.sort();
        if let Some(plan_md) = md_files.first() {
            match create_project_from_markdown_plan(plan_md, &out_dir) {
                Ok((_p, _h, summary)) => {
                    self.reload_workspace_dir(&out_dir);
                    self.record_recent_plan(plan_md);
                    let nav = src_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(src_dir);
                    self.record_project_dir(nav);
                    let (s_shots, s_lines, s_dir) = (summary.shots_imported.to_string(), summary.lines_imported.to_string(), out_dir.display().to_string());
                    self.status_line = self.i18n.tf(
                        "status.episode_imported",
                        &[("shots", &s_shots), ("lines", &s_lines), ("dir", &s_dir)],
                    );
                }
                Err(e) => {
                    self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
                }
            }
            return;
        }

        let msg = format!(
            "No vcue_project.json, director episode, or .md plan found in {}",
            src_dir.display()
        );
        self.status_line = self.i18n.tf("status.error", &[("message", &msg)]);
    }

    pub(crate) fn action_add_shot(&mut self) {
        if !self.project_loaded {
            return;
        }
        let fps = self.project.chapter.fps.max(1);
        let new_idx = add_shot_to_project(
            &mut self.project,
            &mut self.history,
            "",
            fps * 15,
            QualityTier::Standard,
            "",
        );
        self.selected_shot = new_idx;
        let title = self
            .current_shot()
            .map(|s| s.title.clone())
            .unwrap_or_else(|| format!("Shot {}", new_idx + 1));
        self.note_non_text_mutation();
        self.refresh_tier_summary();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.sync_shot_context(Some(0));
        self.status_line = self.i18n.tf("status.shot_added", &[("title", &title)]);
    }

    pub(crate) fn action_delete_shot(&mut self, idx: usize) {
        if !self.project_loaded || idx >= self.project.chapter.shot_ids.len() {
            return;
        }
        let prev = self.project.clone();
        match delete_shot_from_project(&mut self.project, idx) {
            Ok(shot_id) => {
                self.history
                    .push_undo(format!("Delete shot: {shot_id}"), prev);
                self.note_non_text_mutation();
                let max_idx = self.project.chapter.shot_ids.len().saturating_sub(1);
                self.selected_shot = self.selected_shot.min(max_idx);
                self.shot_scroll = self.shot_scroll.min(max_idx);
                self.refresh_tier_summary();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.sync_shot_context(Some(0));
                let idx_s = (idx + 1).to_string();
                self.status_line = self.i18n.tf("status.shot_deleted", &[("index", &idx_s)]);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_move_shot(&mut self, idx: usize, delta: isize) {
        let len = self.project.chapter.shot_ids.len();
        if !self.project_loaded || idx >= len {
            return;
        }
        let target = idx as isize + delta;
        if target < 0 || (target as usize) >= len {
            return;
        }
        let to_idx = target as usize;
        let prev = self.project.clone();
        match move_shot_in_project(&mut self.project, idx, to_idx) {
            Ok(new_pos) => {
                self.history
                    .push_undo(format!("Move shot {} -> {}", idx + 1, new_pos + 1), prev);
                self.note_non_text_mutation();
                self.selected_shot = new_pos;
                self.refresh_tier_summary();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                let pos_s = (new_pos + 1).to_string();
                self.status_line = self.i18n.tf("status.shot_moved", &[("index", &pos_s)]);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_adjust_shot_duration(&mut self, delta_frames: i32) {
        if !self.project_loaded || self.selected_shot >= self.project.chapter.shot_ids.len() {
            return;
        }
        let prev = self.project.clone();
        match adjust_shot_duration(&mut self.project, self.selected_shot, delta_frames) {
            Ok(new_frames) => {
                self.history.push_undo(
                    format!("Adjust shot duration ({new_frames}f)"),
                    prev,
                );
                self.note_non_text_mutation();
                let fps = self.project.chapter.fps.max(1);
                let sec_s = format!("{:.1}", new_frames as f64 / fps as f64);
                let frames_s = new_frames.to_string();
                self.playhead_frame = self.playhead_frame.min(new_frames.saturating_sub(1));
                self.defect_end = self.defect_end.min(new_frames).max(1);
                self.defect_start = self.defect_start.min(self.defect_end.saturating_sub(1));
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = self.i18n.tf(
                    "status.shot_duration",
                    &[("sec", &sec_s), ("frames", &frames_s)],
                );
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_add_line(&mut self) {
        if !self.project_loaded {
            return;
        }
        let assign_idx = if self.project.chapter.shot_ids.is_empty() {
            None
        } else {
            Some(self.selected_shot)
        };
        let new_idx = add_line_to_project(
            &mut self.project,
            &mut self.history,
            "Narrator",
            "",
            assign_idx,
        );
        self.selected_line = new_idx;
        self.note_non_text_mutation();
        self.line_audio_cache = build_line_audio_cache(&self.workspace_dir, &self.project);
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.status_line = self.i18n.t("status.line_added").to_string();
    }

    pub(crate) fn action_delete_line(&mut self, idx: usize) {
        if !self.project_loaded || idx >= self.project.lines.len() {
            return;
        }
        let prev = self.project.clone();
        match delete_line_from_project(&mut self.project, idx) {
            Ok(lid) => {
                self.history.push_undo(format!("Delete line: {lid}"), prev);
                self.note_non_text_mutation();
                let max_idx = self.project.lines.len().saturating_sub(1);
                self.selected_line = self.selected_line.min(max_idx);
                self.line_scroll = self.line_scroll.min(max_idx);
                self.line_audio_cache =
                    build_line_audio_cache(&self.workspace_dir, &self.project);
                self.prefilter_cache =
                    run_line_prefilter_cache(&self.workspace_dir, &self.project);
                self.refresh_shot_audio_player();
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                let idx_s = (idx + 1).to_string();
                self.status_line = self.i18n.tf("status.line_deleted", &[("index", &idx_s)]);
            }
            Err(e) => {
                self.status_line = self.i18n.tf("status.error", &[("message", &e)]);
            }
        }
    }

    pub(crate) fn action_add_character(&mut self) {
        if !self.project_loaded {
            return;
        }
        let new_idx = add_character_sheet_to_project(&mut self.project, &mut self.history, "", "");
        self.selected_sheet = new_idx;
        let name = self
            .current_sheet()
            .map(|s| s.character_id.clone())
            .unwrap_or_else(|| format!("Character {}", new_idx + 1));
        self.note_non_text_mutation();
        self.refresh_selected_sheet_views();
        self.dirty = true;
        let _ = self.persist_workspace();
        self.refresh_change_impact_async();
        self.status_line = self.i18n.tf("status.character_added", &[("name", &name)]);
    }

    pub(crate) fn action_scroll_shot_list(&mut self, delta: i32) {
        let max_sc = self.project.chapter.shot_ids.len().saturating_sub(1);
        self.shot_scroll =
            (self.shot_scroll as isize + delta as isize).clamp(0, max_sc as isize) as usize;
    }

    pub(crate) fn action_scroll_line_list(&mut self, delta: i32) {
        let max_sc = self.project.lines.len().saturating_sub(1);
        self.line_scroll =
            (self.line_scroll as isize + delta as isize).clamp(0, max_sc as isize) as usize;
    }

    pub(crate) fn action_next_workflow_step(&mut self) {
        let next = ((self.active_tab as usize) + 1).min(WorkbenchTab::Export as usize);
        self.apply_action(vcue_gui_primitives::controls::Action::SelectTab(next));
    }

    pub(crate) fn action_cancel_job(&mut self, idx: usize) {
        let Some(job) = self.jobs.get(idx) else {
            return;
        };
        let job_id = job.id.clone();
        if job.state == "done" {
            self.status_line = format!("Cannot cancel completed job '{job_id}'");
            return;
        }
        if self.is_demo {
            self.jobs[idx].state = "failed".to_string();
            self.jobs[idx].error = Some("cancelled by user".to_string());
            self.status_line = format!("[Demo] Cancelled job '{job_id}'");
            return;
        }
        match cancel_job_file(&self.workspace_dir, &job_id) {
            Ok(()) => {
                self.jobs = load_real_jobs(&self.workspace_dir);
                self.status_line = format!("Cancelled job '{job_id}'");
            }
            Err(e) => self.status_line = e,
        }
    }

    pub(crate) fn action_retry_job(&mut self, idx: usize) {
        let Some(job) = self.jobs.get(idx) else {
            return;
        };
        let job_id = job.id.clone();
        if self.is_demo {
            self.jobs[idx].state = "planned".to_string();
            self.jobs[idx].error = None;
            self.status_line = format!("[Demo] Re-queued job '{job_id}'");
            return;
        }
        match retry_job_file(&self.workspace_dir, &job_id) {
            Ok(()) => {
                self.jobs = load_real_jobs(&self.workspace_dir);
                self.status_line = format!("Re-queued job '{job_id}' (planned)");
            }
            Err(e) => self.status_line = e,
        }
    }
}
