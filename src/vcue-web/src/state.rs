//! Shared `WebStudioState` managing the live VCUE workspace, `ProjectV4`, `ProjectHistoryV4`,
//! pluggable `I18n` language packs, `UserPrefs`, remembered directories/plans, audio prefilter
//! metadata, anchor extraction snapshots, and JSON state serialization for `/api/state`.

pub use crate::state_helpers::{
    copy_into_subdir_if_external, demo_cluster, demo_project, empty_cluster, empty_project,
    next_unique_project_dir, parse_tier, resolve_workspace_path, seed_for_tag, synth_style,
    synthesize_mock_bgm_wav, synthesize_mock_voice_wav,
};

use crate::api_live_gpu::LiveGpuWebRuntime;
use crate::state_helpers::{
    build_line_audio_meta, init_i18n_and_prefs, load_or_init_model_catalog, load_real_jobs,
    should_record_recent_path, should_use_user_prefs,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use vcue_core::{
    discover_blender, evaluate_all_shots_blocking, load_v4_workspace_recovering_history,
    pose_presets_catalog, save_v4_workspace_pair_merging_disk, validate_chapter_line_timings,
    workspace_project_sha256, BlenderDiscoveryInfo, LineTimingViolation,
};
use vcue_gui_primitives::i18n::{I18n, DEFAULT_LANG};
use vcue_gui_primitives::prefs::{UserPrefs, MAX_RECENT_PLANS, MAX_RECENT_PROJECTS};
use vcue_job::ModelCatalog;
use vcue_memguard::{Level, Limits};
use vcue_model::{
    audit_project_tiers_with_history, load_json, sheet_age_display, sheet_display_name,
    sheet_title_display, ChangeImpactReport, ChapterTierSummary, ComputeClusterConfig,
    ProjectHistoryV4, ProjectV4, StaleStatus, PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};
use vcue_splice::read_process_rss_kib;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebJobView {
    pub id: String,
    pub node_id: String,
    pub gpu_index: u32,
    pub kind: String,
    pub segment_id: String,
    pub state: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LineAudioMeta {
    pub has_wav: bool,
    pub duration_sec: f64,
    pub prefilter_passed: Option<bool>,
    pub prefilter_score: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnchorCandidateView {
    pub frame: u32,
    pub url: String,
    pub recommended: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnchorExtractionSnapshot {
    pub shot_id: String,
    pub base_take_id: String,
    pub defect_start: u32,
    pub defect_end: u32,
    pub before: Vec<AnchorCandidateView>,
    pub after: Vec<AnchorCandidateView>,
    pub recommended_before: Option<u32>,
    pub recommended_after: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebExportSummary {
    pub output_mp4: String,
    pub media_url: String,
    pub master_wav: String,
    pub total_frames: u32,
    pub probed_frames: u32,
    pub voice_count: usize,
    pub bgm_count: usize,
    pub verified_ok: bool,
    pub mode: String,
    pub has_mock_assets: bool,
    pub unapproved_shots: Vec<String>,
}

pub struct WebStudioState {
    pub workspace_dir: PathBuf,
    pub missing_project: bool,
    pub project_loaded: bool,
    pub is_demo: bool,
    pub load_errors: Vec<String>,
    pub base_load_errors: Vec<String>,
    pub i18n: I18n,
    pub prefs: UserPrefs,
    pub project: ProjectV4,
    pub history: ProjectHistoryV4,
    pub change_impact: ChangeImpactReport,
    pub line_timing_violations: Vec<LineTimingViolation>,
    pub tier_summary: ChapterTierSummary,
    pub model_catalog: ModelCatalog,
    pub cluster: ComputeClusterConfig,
    pub jobs: Vec<WebJobView>,
    pub line_audio_previews: BTreeMap<String, LineAudioMeta>,
    pub export_summary: Option<WebExportSummary>,
    pub last_anchors: Option<AnchorExtractionSnapshot>,
    pub blender_info: BlenderDiscoveryInfo,
    pub live_gpu: Arc<LiveGpuWebRuntime>,
    pub status_message: String,
    pub limits: Limits,
    pub project_mtime_ms: u64,
    pub remarks_mtime_ms: u64,
    pub project_rev: u64,
    pub remarks_rev: u64,
    project_disk_sig: (u64, u32, u64),
    remarks_disk_sig: (u64, u32, u64),
    last_saved_project_sha: Option<String>,
    last_saved_project_snapshot: Option<ProjectV4>,
}

fn read_file_disk_sig(path: &Path) -> ((u64, u32, u64), u64) {
    let Ok(meta) = fs::metadata(path) else {
        return ((0, 0, 0), 0);
    };
    let len = meta.len();
    let (secs, nanos) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let mtime_ms = secs.saturating_mul(1000).saturating_add(u64::from(nanos / 1_000_000));
    ((secs, nanos, len), mtime_ms)
}

impl WebStudioState {
    pub fn load_workspace(workspace_dir: &Path, lang_override: Option<&str>) -> Self {
        let dir = workspace_dir.to_path_buf();
        let (i18n, prefs) = init_i18n_and_prefs(&dir, lang_override);
        let blender_info = discover_blender(prefs.blender_bin.as_deref(), Some(&dir));
        let mut state = Self {
            workspace_dir: dir.clone(),
            missing_project: true,
            project_loaded: false,
            is_demo: false,
            load_errors: Vec::new(),
            base_load_errors: Vec::new(),
            i18n,
            prefs,
            project: empty_project(),
            history: ProjectHistoryV4::new(),
            change_impact: empty_project().compute_change_impact(),
            line_timing_violations: Vec::new(),
            tier_summary: audit_project_tiers_with_history(&empty_project(), None),
            model_catalog: ModelCatalog::default_pre_gpu(),
            cluster: empty_cluster(),
            jobs: Vec::new(),
            line_audio_previews: BTreeMap::new(),
            export_summary: None,
            last_anchors: None,
            blender_info,
            live_gpu: Arc::new(LiveGpuWebRuntime::new()),
            status_message: String::new(),
            limits: Limits::default(),
            project_mtime_ms: 0,
            remarks_mtime_ms: 0,
            project_rev: 0,
            remarks_rev: 0,
            project_disk_sig: (0, 0, 0),
            remarks_disk_sig: (0, 0, 0),
            last_saved_project_sha: None,
            last_saved_project_snapshot: None,
        };
        state.reload_workspace_dir(&dir);
        state
    }

    pub fn load_demo(workspace_dir: &Path, lang_override: Option<&str>) -> Self {
        let mut state = Self::load_workspace(workspace_dir, lang_override);
        state.enter_demo_mode();
        state
    }

    pub fn reload_workspace_dir(&mut self, new_dir: &Path) {
        let dir = new_dir.to_path_buf();
        self.workspace_dir = dir.clone();
        let _ = vcue_core::reconcile_stale_sending_remarks(&dir);
        self.is_demo = false;
        self.export_summary = None;
        self.last_anchors = None;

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
        self.jobs = load_real_jobs(&dir);
        self.refresh_blender_info();
        self.refresh_derived();
        self.last_saved_project_sha = if project_loaded {
            workspace_project_sha256(&dir)
        } else {
            None
        };
        self.last_saved_project_snapshot = if project_loaded {
            Some(self.project.clone())
        } else {
            None
        };
        self.sync_disk_markers(true);

        if project_loaded {
            self.record_recent_project(&dir);
            let path_s = dir.display().to_string();
            self.status_message = self.i18n.tf("status.project_opened", &[("path", &path_s)]);
        } else if missing_project {
            self.status_message = self.i18n.t("status.welcome_ready").to_string();
        } else {
            let err_s = self
                .load_errors
                .first()
                .cloned()
                .unwrap_or_else(|| PROJECT_V4_FILENAME.to_string());
            self.status_message = self.i18n.tf("status.error", &[("message", &err_s)]);
        }
    }

    pub fn enter_demo_mode(&mut self) {
        self.is_demo = true;
        self.project_loaded = true;
        self.missing_project = false;
        self.base_load_errors.clear();
        self.load_errors.clear();
        self.export_summary = None;
        self.last_anchors = None;
        self.project = demo_project();
        self.history = ProjectHistoryV4::new();
        self.history.selected_shot_id = self.project.chapter.shot_ids.first().cloned();
        self.model_catalog = ModelCatalog::default_pre_gpu();
        self.cluster = demo_cluster();
        self.jobs = Vec::new();
        self.last_saved_project_sha = None;
        self.last_saved_project_snapshot = None;
        self.refresh_derived();
        self.status_message = self.i18n.t("status.demo_loaded").to_string();
    }

    pub fn reload_project_and_history_from_disk(&mut self) -> Result<(), String> {
        if self.is_demo || !self.project_loaded {
            return Ok(());
        }
        let (project, history, hist_warn) =
            load_v4_workspace_recovering_history(&self.workspace_dir)?;
        self.project = project;
        self.history = history;
        if let Some(w) = hist_warn {
            if !self.base_load_errors.contains(&w) {
                self.base_load_errors.push(w);
            }
        }
        self.model_catalog = load_or_init_model_catalog(&self.workspace_dir);
        self.jobs = load_real_jobs(&self.workspace_dir);
        self.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
        self.last_saved_project_snapshot = Some(self.project.clone());
        self.sync_project_disk_marker(true);
        self.refresh_derived();
        Ok(())
    }

    pub(crate) fn try_reload_if_project_changed_on_disk(&mut self) -> Result<(), String> {
        if self.is_demo || !self.project_loaded {
            return Ok(());
        }
        let disk_sha = workspace_project_sha256(&self.workspace_dir);
        if disk_sha.is_some() && disk_sha != self.last_saved_project_sha {
            self.reload_project_and_history_from_disk()?;
        }
        Ok(())
    }

    pub(crate) fn reload_if_project_changed_on_disk(&mut self) {
        let _ = self.try_reload_if_project_changed_on_disk();
    }

    pub fn persist_workspace(&mut self) -> Result<(), String> {
        if self.is_demo {
            return Ok(());
        }
        if !self.project_loaded {
            return Err(self.i18n.t("status.save_blocked").to_string());
        }
        let new_sha = save_v4_workspace_pair_merging_disk(
            &self.workspace_dir,
            self.last_saved_project_snapshot.as_ref(),
            self.last_saved_project_sha.as_deref(),
            &mut self.project,
            &mut self.history,
        )?;
        self.last_saved_project_sha = Some(new_sha);
        self.last_saved_project_snapshot = Some(self.project.clone());
        self.sync_project_disk_marker(true);
        Ok(())
    }

    fn sync_project_disk_marker(&mut self, bump_rev: bool) {
        let (p_sig, p_ms) = read_file_disk_sig(&self.workspace_dir.join(PROJECT_V4_FILENAME));
        if p_sig != self.project_disk_sig || bump_rev {
            self.project_disk_sig = p_sig;
            self.project_mtime_ms = if p_ms > 0 {
                p_ms.max(self.project_mtime_ms)
            } else {
                0
            };
            self.project_rev = self.project_rev.saturating_add(1);
        }
    }

    pub fn sync_disk_markers(&mut self, bump_rev: bool) {
        self.sync_project_disk_marker(bump_rev);
        let (r_sig, r_ms) = read_file_disk_sig(&self.workspace_dir.join(REMARKS_V1_FILENAME));
        if r_sig != self.remarks_disk_sig || bump_rev {
            self.remarks_disk_sig = r_sig;
            self.remarks_mtime_ms = if r_ms > 0 {
                r_ms.max(self.remarks_mtime_ms)
            } else {
                0
            };
            self.remarks_rev = self.remarks_rev.saturating_add(1);
        }
    }

    /// Lightweight `fs::metadata` check for external edits to `vcue_project.json` or
    /// `vcue_remarks.json` (zero allocation when unchanged). Reloads project/history cleanly
    /// if `vcue_project.json` changed on disk. Returns `(project_changed, remarks_changed)`.
    pub fn check_and_reload_external_changes(&mut self) -> (bool, bool) {
        if self.is_demo {
            return (false, false);
        }
        let mut project_changed = false;
        let mut remarks_changed = false;

        let proj_path = self.workspace_dir.join(PROJECT_V4_FILENAME);
        let (p_sig, p_ms) = read_file_disk_sig(&proj_path);
        if p_sig != self.project_disk_sig {
            self.project_disk_sig = p_sig;
            self.project_mtime_ms = if p_ms > 0 {
                p_ms.max(self.project_mtime_ms.saturating_add(1))
            } else {
                0
            };
            self.project_rev = self.project_rev.saturating_add(1);
            project_changed = true;
            if p_sig != (0, 0, 0) {
                match load_v4_workspace_recovering_history(&self.workspace_dir) {
                    Ok((p, mut h, hist_warn)) => {
                        let mut errs = Vec::new();
                        if let Some(w) = hist_warn { errs.push(w); }
                        if let Some(note) = h.interrupted_job_note.take() {
                            errs.push(self.i18n.tf("status.interrupted_job", &[("note", &note)]));
                        }
                        self.project = p;
                        self.history = h;
                        self.project_loaded = true;
                        self.missing_project = false;
                        self.base_load_errors = errs;
                        self.last_saved_project_sha = workspace_project_sha256(&self.workspace_dir);
                        self.last_saved_project_snapshot = Some(self.project.clone());
                        self.refresh_derived();
                    }
                    Err(e) => {
                        let msg = format!("Failed to reload {PROJECT_V4_FILENAME}: {e}");
                        self.base_load_errors = vec![msg.clone()];
                        self.load_errors = vec![msg.clone()];
                        self.status_message = self.i18n.tf("status.error", &[("message", &msg)]);
                    }
                }
            }
        }

        let rem_path = self.workspace_dir.join(REMARKS_V1_FILENAME);
        let (r_sig, r_ms) = read_file_disk_sig(&rem_path);
        if r_sig != self.remarks_disk_sig {
            self.remarks_disk_sig = r_sig;
            self.remarks_mtime_ms = if r_ms > 0 {
                r_ms.max(self.remarks_mtime_ms.saturating_add(1))
            } else {
                0
            };
            self.remarks_rev = self.remarks_rev.saturating_add(1);
            remarks_changed = true;
        }

        (project_changed, remarks_changed)
    }

    pub fn refresh_derived(&mut self) {
        if self.is_demo {
            self.model_catalog.allow_live_gpu = false;
        }
        self.tier_summary = audit_project_tiers_with_history(&self.project, Some(&self.history));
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
        self.line_audio_previews = if self.project_loaded && !self.is_demo {
            build_line_audio_meta(&self.workspace_dir, &self.project)
        } else {
            BTreeMap::new()
        };
        self.load_errors = self.base_load_errors.clone();
        if !self.is_demo && self.project_loaded {
            for missing in &self.change_impact.missing_files {
                self.load_errors
                    .push(self.i18n.tf("status.missing_file", &[("path", missing)]));
            }
        }
    }

    pub fn refresh_blender_info(&mut self) {
        self.blender_info = discover_blender(
            self.prefs.blender_bin.as_deref(),
            Some(&self.workspace_dir),
        );
    }

    pub fn save_prefs_best_effort(&self) {
        if should_use_user_prefs() {
            let _ = self.prefs.save();
        }
    }

    pub fn source_plan_path(&self) -> Option<&str> {
        if self.is_demo || !self.project_loaded {
            None
        } else {
            self.history.source_plan_path.as_deref()
        }
    }

    pub fn set_source_plan_path(&mut self, plan_path: Option<String>) {
        self.history.source_plan_path = plan_path;
    }

    /// Resolve remembered directory for a file/folder browser `kind` without canonicalizing
    /// symlinks/FUSE mounts.
    pub fn remembered_dir_for_kind(&self, kind: &str) -> Option<String> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "plan" => self.prefs.last_plan_dir.clone().or_else(|| {
                self.history
                    .source_plan_path
                    .as_deref()
                    .and_then(|p| Path::new(p).parent())
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
            }),
            "wav" | "mp4" | "png" => self.prefs.last_media_dir.clone(),
            "project" | "episode" => self.prefs.last_project_dir.clone(),
            _ => None,
        }
    }

    pub fn record_recent_project(&mut self, dir: &Path) {
        if should_record_recent_path(dir) {
            self.prefs.record_project_dir(dir);
            self.prefs.record_recent(dir);
            self.save_prefs_best_effort();
        }
    }

    /// Record a verbatim plan path in shared `UserPrefs` (NEVER canonicalized, preserving
    /// FUSE/symlink paths such as cloud drive mounts).
    pub fn record_recent_plan(&mut self, plan_path_verbatim: &str) {
        let trimmed = plan_path_verbatim.trim();
        if trimmed.is_empty() {
            return;
        }
        let p = Path::new(trimmed);
        if should_record_recent_path(p) {
            self.prefs.record_recent_plan(p);
            self.save_prefs_best_effort();
        }
    }

    /// Record a verbatim media directory from a user-selected media file path in shared `UserPrefs`.
    pub fn record_media_file_dir(&mut self, src_path_verbatim: &str) {
        if let Some(parent) = Path::new(src_path_verbatim.trim()).parent() {
            if !parent.as_os_str().is_empty() && should_record_recent_path(parent) {
                self.prefs.record_media_dir(parent);
                self.save_prefs_best_effort();
            }
        }
    }

    pub fn valid_recent_projects(&self) -> Vec<String> {
        self.prefs
            .recent_projects
            .iter()
            .filter(|p| Path::new(p).join(PROJECT_V4_FILENAME).is_file())
            .take(MAX_RECENT_PROJECTS)
            .cloned()
            .collect()
    }

    pub fn valid_recent_plans(&self) -> Vec<String> {
        self.prefs
            .recent_plans
            .iter()
            .filter(|p| Path::new(p).is_file())
            .take(MAX_RECENT_PLANS)
            .cloned()
            .collect()
    }

    pub fn localized_impact_summary(&self) -> String {
        let imp = &self.change_impact;
        if imp.stale_shot_count > 0 || imp.stale_line_count > 0 {
            let s = imp.stale_shot_count.to_string();
            let l = imp.stale_line_count.to_string();
            self.i18n
                .tf("plan.impact_stale", &[("shots", &s), ("lines", &l)])
        } else if imp.indeterminate_shot_count > 0 {
            let s = imp.indeterminate_shot_count.to_string();
            self.i18n
                .tf("plan.impact_indeterminate", &[("shots", &s)])
        } else {
            self.i18n.t("plan.impact_fresh").to_string()
        }
    }

    pub fn localize_impact_reason(&self, raw: &str) -> String {
        if self.i18n.active_code() == "ko" {
            return raw.to_string();
        }
        let prefixes: [(&str, &str); 26] = [
            ("대사 음성 누락: ", "Missing dialogue audio: "),
            (
                "대사 텍스트 변경으로 음성 갱신 필요: ",
                "Dialogue text edited (voice refresh needed): ",
            ),
            ("파일 누락: 테이크 영상 ", "Missing take video: "),
            ("파일 누락: 대사 오디오 ", "Missing dialogue audio file: "),
            ("파일 누락: 시트 이미지 ", "Missing character sheet image: "),
            ("파일 누락: BGM 오디오 ", "Missing BGM audio file: "),
            ("파일 누락: 수리 입력 참조 ", "Missing repair input: "),
            ("파일 누락: ", "Missing file: "),
            ("영상 파일 디스크 해시 변경됨: ", "Take video modified on disk: "),
            ("디스크 파일 변경됨: 대사 오디오 ", "Dialogue audio modified on disk: "),
            ("디스크 파일 변경됨: 시트 이미지 ", "Sheet image modified on disk: "),
            ("디스크 파일 변경됨: BGM 오디오 ", "BGM audio modified on disk: "),
            ("디스크 파일 변경됨: 수리 입력 참조 ", "Repair input modified on disk: "),
            ("디스크 파일 변경됨: ", "File modified on disk: "),
            ("파일 읽기 오류: 테이크 영상 ", "Read error on take video: "),
            ("파일 읽기 오류: 대사 오디오 ", "Read error on dialogue audio: "),
            ("파일 읽기 오류: 시트 이미지 ", "Read error on sheet image: "),
            ("파일 읽기 오류: BGM 오디오 ", "Read error on BGM audio: "),
            ("파일 읽기 오류: 수리 입력 참조 ", "Read error on repair input: "),
            ("파일 읽기 오류: ", "File read error: "),
            ("대사 오디오 해시 변경됨: ", "Dialogue audio updated: "),
            ("대사 오디오 추가 또는 변경됨: ", "Dialogue audio added/updated: "),
            ("시트 이미지 해시 변경됨: ", "Sheet image updated: "),
            ("시트 이미지 추가 또는 변경됨: ", "Sheet image added/updated: "),
            ("BGM 오디오 해시 변경됨: ", "BGM audio updated: "),
            ("이전 입력 참조 변경 또는 제거됨: ", "Previous input changed or removed: "),
        ];
        for (ko_pfx, en_pfx) in prefixes {
            if let Some(rest) = raw.strip_prefix(ko_pfx) {
                return format!("{en_pfx}{rest}");
            }
        }
        raw.to_string()
    }

    pub fn merged_i18n_strings(&self) -> BTreeMap<String, String> {
        let mut merged = BTreeMap::new();
        if let Some(en) = self.i18n.pack(DEFAULT_LANG) {
            for (k, v) in en.entries() {
                merged.insert(k.clone(), v.clone());
            }
        }
        if self.i18n.active_code() != DEFAULT_LANG {
            if let Some(active) = self.i18n.pack(self.i18n.active_code()) {
                for (k, v) in active.entries() {
                    if !v.is_empty() {
                        merged.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        merged
    }

    /// Build the canonical `/api/state` studio snapshot consumed by Wave 2 `web-ui`.
    pub fn to_state_json(&self) -> Value {
        let available_langs: Vec<Value> = self
            .i18n
            .available_codes()
            .into_iter()
            .map(|code| {
                let label = self
                    .i18n
                    .pack(&code)
                    .map(|p| p.label.clone())
                    .unwrap_or_else(|| code.to_uppercase());
                json!({ "code": code, "label": label })
            })
            .collect();

        let mut localized_shot_statuses = BTreeMap::new();
        let mut all_localized_reasons = Vec::new();
        for (shot_id, st) in &self.change_impact.shot_statuses {
            match st {
                StaleStatus::Fresh => {
                    localized_shot_statuses.insert(shot_id.clone(), json!({ "status": "fresh" }));
                }
                StaleStatus::Indeterminate => {
                    localized_shot_statuses
                        .insert(shot_id.clone(), json!({ "status": "indeterminate" }));
                }
                StaleStatus::NeedsRefresh { reasons } => {
                    let loc: Vec<String> = reasons
                        .iter()
                        .map(|r| self.localize_impact_reason(r))
                        .collect();
                    for r in &loc {
                        if !all_localized_reasons.contains(r) {
                            all_localized_reasons.push(r.clone());
                        }
                    }
                    localized_shot_statuses.insert(
                        shot_id.clone(),
                        json!({ "status": "needs_refresh", "reasons": loc }),
                    );
                }
            }
        }

        let rss_kib = read_process_rss_kib();
        let rss_mib = ((rss_kib as f64 / 1024.0) * 100.0).round() / 100.0;
        let mem_level = match self.limits.level(rss_kib) {
            Level::Ok => "ok",
            Level::Orange => "orange",
            Level::Red => "red",
        };
        let theme = match self.prefs.theme.as_str() {
            "light" => "light",
            "system" => "system",
            _ => "dark",
        };

        let computed_spans_json: Vec<Value> = self
            .project
            .computed_shot_spans()
            .into_iter()
            .map(|s| {
                json!({
                    "shot_id": s.shot_id,
                    "start_frame": s.start_frame,
                    "end_frame": s.end_frame,
                    "duration_frames": s.duration_frames,
                })
            })
            .collect();

        let lang_code = self.i18n.active_code();
        let sheet_labels: BTreeMap<String, Value> = self
            .project
            .sheets
            .iter()
            .map(|sh| {
                (
                    sh.id.clone(),
                    json!({
                        "display_name": sheet_display_name(&self.project, sh, lang_code),
                        "age_label": sheet_age_display(sh, lang_code),
                        "title": sheet_title_display(&self.project, sh, lang_code),
                    }),
                )
            })
            .collect();

        json!({
            "ok": true,
            "workspace_dir": self.workspace_dir.to_string_lossy(),
            "missing_project": self.missing_project,
            "project_loaded": self.project_loaded,
            "is_demo": self.is_demo,
            "load_errors": self.load_errors,
            "source_plan_path": self.source_plan_path(),
            "lang": {
                "code": self.i18n.active_code(),
                "label": self.i18n.active_label(),
                "available": available_langs,
                "strings": self.merged_i18n_strings(),
            },
            "theme": theme,
            "prefs": {
                "recent_projects": self.valid_recent_projects(),
                "recent_plans": self.valid_recent_plans(),
                "last_plan_path": self.prefs.last_plan_path,
                "last_plan_dir": self.prefs.last_plan_dir,
                "last_media_dir": self.prefs.last_media_dir,
                "last_project_dir": self.prefs.last_project_dir,
                "blender_bin": self.prefs.blender_bin,
            },
            "blender": self.blender_info,
            "pose_presets": pose_presets_catalog(),
            "blocking_evals": evaluate_all_shots_blocking(&self.project),
            "project": self.project,
            "sheet_labels": sheet_labels,
            "chapter_part_labels": self.project.chapter_part_labels(),
            "computed_spans": computed_spans_json,
            "total_frames": self.project.total_frames(),
            "undo_count": self.history.undo_stack.len(),
            "redo_count": self.history.redo_stack.len(),
            "seam_reviews": self.history.seam_reviews,
            "active_repair_id": self.history.active_repair_id,
            "tier_summary": self.tier_summary,
            "change_impact": {
                "summary": self.localized_impact_summary(),
                "summary_ko": self.change_impact.summary_ko,
                "reasons": all_localized_reasons,
                "shot_statuses": localized_shot_statuses,
                "unapproved_shot_ids": self.change_impact.unapproved_shot_ids,
                "stale_line_count": self.change_impact.stale_line_count,
                "stale_shot_count": self.change_impact.stale_shot_count,
                "indeterminate_shot_count": self.change_impact.indeterminate_shot_count,
                "missing_files": self.change_impact.missing_files,
                "disk_changed_files": self.change_impact.disk_changed_files,
            },
            "line_timing_violations": self.line_timing_violations,
            "unassigned_line_ids": self.project.unassigned_line_ids(),
            "line_audio_previews": self.line_audio_previews,
            "model_catalog_summary": {
                "allow_live_gpu": !self.is_demo && self.model_catalog.allow_live_gpu,
                "profile_count": self.model_catalog.profiles.len(),
            },
            "cluster": self.cluster,
            "jobs": self.jobs,
            "export_summary": self.export_summary,
            "last_anchors": self.last_anchors,
            "rss_mib": rss_mib,
            "mem_level": mem_level,
            "status_message": self.status_message,
            "project_rev": self.project_rev,
            "remarks_rev": self.remarks_rev,
            "project_mtime_ms": self.project_mtime_ms,
            "remarks_mtime_ms": self.remarks_mtime_ms,
        })
    }

    pub fn ok_response_json(&self, message: impl Into<String>) -> Value {
        json!({
            "ok": true,
            "message": message.into(),
            "state": self.to_state_json(),
        })
    }
}
