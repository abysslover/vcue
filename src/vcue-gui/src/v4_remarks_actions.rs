//! V8/V10 Native GUI Always-Visible Remarks actions:
//! - Auto-captures current UI context (tab, shot_id, local/global frame, dragged range,
//!   chapter time, video path, BGM candidate & pos)
//! - Appends atomically to `vcue_remarks.json` via `vcue_core::add_remark`
//! - Persists optional target Lico session (`set_remarks_lico_session`) and forwards saved
//!   remarks asynchronously (`spawn_lico_remark_send`)
//! - Supports one-click `WatchRemarkRange` ("Fixed - Watch again") jumping straight to `0. Watch`.

use crate::state::{WorkbenchState, WorkbenchTab};
use crate::v4_bgm_actions::format_mm_ss;
use crate::workspace::resolve_workspace_path;
use std::path::{Path, PathBuf};
use vcue_core::{
    add_remark_with_options_no_fsync, carry_forward_remark_no_fsync, format_review_ref,
    get_remarks_lico_session, load_remarks, normalize_lico_session_name,
    populate_remark_context_version, prepare_remark_for_lico_retry_no_fsync,
    reconcile_stale_sending_remarks_no_fsync, resolve_remark_no_fsync,
    set_remarks_lico_session_no_fsync, spawn_lico_remark_send, ReviewLoopMode,
};
use vcue_gui_primitives::controls::{Action, TextInputTarget};
use vcue_model::{remark_version_state, RemarkBoardFilter, RemarkContext, RemarkTakeRef};
use vcue_splice::RgbFrame;

fn decode_prior_video_frame(
    workspace_dir: &Path,
    rel_video_path: &str,
    local_frame: u32,
    fps: u32,
) -> Option<RgbFrame> {
    let clean = rel_video_path.trim().replace('\\', "/");
    if clean.is_empty() || clean.contains("..") {
        return None;
    }
    let path = resolve_workspace_path(workspace_dir, &clean);
    if !path.is_file() {
        return None;
    }
    let ffmpeg = vcue_splice::find_ffmpeg_bin().ok()?;
    let tw: u32 = 224;
    let th: u32 = 126;
    let expected = (tw as usize) * (th as usize) * 3;
    let sec = (local_frame as f64) / (fps.max(1) as f64);
    for ts in [format!("{sec:.3}"), "0.000".to_string()] {
        let out = std::process::Command::new(&ffmpeg)
            .args(["-v", "error", "-ss", &ts, "-i"])
            .arg(&path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                &format!("scale={tw}:{th}:force_original_aspect_ratio=decrease,pad={tw}:{th}:(ow-iw)/2:(oh-ih)/2:black"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "pipe:1",
            ])
            .output()
            .ok()?;
        if out.status.success() && out.stdout.len() >= expected {
            return RgbFrame::new(tw, th, out.stdout[..expected].to_vec()).ok();
        }
    }
    None
}

impl WorkbenchState {
    /// Stable lowercase tab identifier stored in `RemarkContext::tab`.
    pub fn active_tab_context_name(&self) -> &'static str {
        match self.active_tab {
            WorkbenchTab::Main => "watch",
            WorkbenchTab::Chapter => "plan",
            WorkbenchTab::Characters => "characters",
            WorkbenchTab::Objects => "objects",
            WorkbenchTab::Blocking => "blocking",
            WorkbenchTab::Sound => "audio",
            WorkbenchTab::Video => "video",
            WorkbenchTab::Export => "export",
        }
    }

    /// Build the auto-attached `RemarkContext` for the current screen position.
    pub fn build_current_remark_context(&self) -> RemarkContext {
        let tab = self.active_tab_context_name().to_string();
        let shot_id = self.current_shot().map(|s| s.id.clone());

        let (local_frame, global_frame) = match self.active_tab {
            WorkbenchTab::Main | WorkbenchTab::Video | WorkbenchTab::Blocking => {
                (Some(self.playhead_frame), Some(self.current_global_frame()))
            }
            _ => (None, None),
        };

        let (range_start_global, range_end_global, range_start_frame, range_end_frame) =
            if let Some(gf) = global_frame {
                let tl = self.chapter_timeline();
                let valid_range = self.active_review_range().filter(|&(rs_g, re_g)| {
                    tl.span(self.selected_shot)
                        .map(|sp| rs_g < sp.global_end_excl && re_g >= sp.global_start)
                        .unwrap_or(false)
                });
                if let Some((rs_g, re_g)) = valid_range {
                    let (rs_f, re_f) = if let Some(span) = tl.span(self.selected_shot) {
                        let max_f = span.duration_frames.saturating_sub(1);
                        let sf = rs_g.saturating_sub(span.global_start).min(max_f);
                        let ef = re_g.saturating_sub(span.global_start).min(max_f);
                        (Some(sf), Some(ef))
                    } else {
                        (local_frame, local_frame)
                    };
                    (Some(rs_g), Some(re_g), rs_f, re_f)
                } else {
                    (Some(gf), Some(gf), local_frame, local_frame)
                }
            } else {
                (None, None, None, None)
            };

        let (bgm_candidate_id, bgm_label, bgm_pos_sec) = if self.active_tab == WorkbenchTab::Main {
            self.active_v0_bgm_context()
        } else if self.active_tab == WorkbenchTab::Sound {
            if let Some(ref cid) = self.bgm_preview_candidate_id {
                let lbl = self
                    .project
                    .chapter
                    .bgm_candidate(cid)
                    .map(|c| c.label.clone())
                    .or_else(|| {
                        if self.bgm_ui.preview_label.is_empty() {
                            None
                        } else {
                            Some(self.bgm_ui.preview_label.clone())
                        }
                    });
                let rounded_pos = (self.bgm_preview_pos_sec * 100.0).round() / 100.0;
                (Some(cid.clone()), lbl, Some(rounded_pos))
            } else if let Some(sel) = self.project.chapter.selected_bgm_candidate() {
                (Some(sel.id.clone()), Some(sel.label.clone()), None)
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        let chapter_time_sec = global_frame.map(|gf| {
            let fps = self.project.chapter.fps.max(1) as f64;
            ((gf as f64 / fps) * 100.0).round() / 100.0
        });

        let active_refs: Vec<RemarkTakeRef> = self
            .remarks
            .referenced_takes
            .iter()
            .filter(|r| self.remarks.input_text.contains(&r.take_id))
            .cloned()
            .map(|mut r| {
                if let Some(tk) = self.project.take(&r.take_id) {
                    if r.shot_id.is_none() {
                        r.shot_id = Some(tk.shot_id.clone());
                    }
                    if r.video_path.is_none() {
                        r.video_path = Some(tk.video.path.clone());
                    }
                }
                r
            })
            .collect();

        let (take_id, video_path, referenced_takes) = if let Some(first) = active_refs.first() {
            (
                Some(first.take_id.clone()),
                first.video_path.clone(),
                Some(active_refs),
            )
        } else if let Some(preview_take) = self.active_preview_take().filter(|t| {
            shot_id
                .as_deref()
                .is_some_and(|sid| t.shot_id == sid)
        }) {
            (
                Some(preview_take.id.clone()),
                Some(preview_take.video.path.clone()),
                None,
            )
        } else {
            (None, None, None)
        };

        let mut ctx = RemarkContext {
            tab,
            shot_id,
            local_frame,
            global_frame,
            range_start_frame,
            range_end_frame,
            range_start_global,
            range_end_global,
            chapter_time_sec,
            take_id,
            video_path,
            audio_paths: None,
            bgm_candidate_id,
            bgm_label,
            bgm_pos_sec,
            referenced_takes,
        };
        populate_remark_context_version(&self.project, &mut ctx, self.remarks.selected_about);
        ctx
    }

    /// Compact single-line context tag shown in the always-visible Remarks dock bar (0 U+00B7).
    pub fn format_current_remark_context_tag(&self) -> String {
        let ctx = self.build_current_remark_context();
        let tab_short = match self.active_tab {
            WorkbenchTab::Main => self.i18n.t("remarks.tab.watch"),
            WorkbenchTab::Chapter => self.i18n.t("remarks.tab.plan"),
            WorkbenchTab::Characters => self.i18n.t("remarks.tab.characters"),
            WorkbenchTab::Objects => self.i18n.t("remarks.tab.objects"),
            WorkbenchTab::Blocking => self.i18n.t("remarks.tab.blocking"),
            WorkbenchTab::Sound => self.i18n.t("remarks.tab.audio"),
            WorkbenchTab::Video => self.i18n.t("remarks.tab.video"),
            WorkbenchTab::Export => self.i18n.t("remarks.tab.export"),
        };
        if self.active_tab == WorkbenchTab::Sound {
            if let Some(ref cid) = ctx.bgm_candidate_id {
                let name = ctx.bgm_label.as_deref().unwrap_or(cid.as_str());
                if let Some(sec) = ctx.bgm_pos_sec {
                    return format!("{tab_short} | {name} {}", format_mm_ss(sec));
                }
                return format!("{tab_short} | {name}");
            }
        }
        if let Some(ref sid) = ctx.shot_id {
            if let (Some(sf), Some(ef), Some(gs), Some(ge)) = (
                ctx.range_start_frame,
                ctx.range_end_frame,
                ctx.range_start_global,
                ctx.range_end_global,
            ) {
                if gs < ge {
                    return format!("{tab_short} | {sid} f{sf}~f{ef}");
                }
            }
            if let Some(lf) = ctx.local_frame {
                if let Some(gf) = ctx.global_frame {
                    return format!("{tab_short} | {sid} {lf}f (g{gf})");
                }
                return format!("{tab_short} | {sid} {lf}f");
            }
            return format!("{tab_short} | {sid}");
        }
        tab_short.to_string()
    }

    /// Queue `vcue_remarks.json` + workspace directory for off-thread `fsync()` durability
    /// (flushed synchronously before quit by `flush_all_saves_before_quit()`).
    pub(crate) fn enqueue_remarks_fsync(&mut self, sync_paths: Vec<PathBuf>) {
        if !sync_paths.is_empty() {
            self.async_ui.fsync_worker.request(sync_paths);
            self.refresh_auto_saved_note();
        }
    }

    /// Called once when opening or switching workspaces: reconciles any remarks left stuck in
    /// `"sending"` from an earlier app exit (without auto-resending) and loads `vcue_remarks.json`.
    pub(crate) fn init_remarks_on_open(&mut self) {
        if !self.is_demo && self.project_loaded {
            if let Ok((_, sync_paths)) =
                reconcile_stale_sending_remarks_no_fsync(&self.workspace_dir)
            {
                self.enqueue_remarks_fsync(sync_paths);
            }
        }
        self.refresh_remarks_from_disk();
    }

    /// Reload `vcue_remarks.json` from disk so newly written CLI/Lico agent replies and
    /// configured `lico_session` appear immediately.
    pub fn refresh_remarks_from_disk(&mut self) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        if let Ok(store) = load_remarks(&self.workspace_dir) {
            self.remarks.items = store.remarks;
            let sess = store
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)
                .or_else(|| get_remarks_lico_session(&self.workspace_dir).ok().flatten());
            self.remarks.lico_session = sess.clone();
            if self.focused_text_input != Some(TextInputTarget::LicoSessionInput) {
                self.remarks.lico_session_input = sess.unwrap_or_default();
            }
            let max_sc = self.remarks.items.len().saturating_sub(1);
            self.remarks.scroll = self.remarks.scroll.min(max_sc);
            self.record_remarks_disk_stamp();
        }
    }

    /// Persist `self.remarks.lico_session_input` into `vcue_remarks.json` after verifying
    /// off the UI thread (`LicoVerifyWorker`) so the window never freezes.
    pub(crate) fn action_save_lico_session(&mut self) {
        if self.is_demo {
            self.status_line = self.i18n.t("remarks.demo_blocked").to_string();
            return;
        }
        if !self.project_loaded {
            self.status_line = self.i18n.t("status.save_blocked").to_string();
            return;
        }
        let norm = normalize_lico_session_name(&self.remarks.lico_session_input);
        if norm == self.remarks.lico_session && !self.remarks.lico_session_error {
            // Cancel any in-flight verification of a different name when reverting back to active.
            self.async_ui.lico_verify_worker.cancel();
            self.remarks.lico_session_notice = None;
            self.remarks.lico_session_input = norm.unwrap_or_default();
            return;
        }
        if let Some(session) = norm {
            self.remarks.lico_session_input = session.clone();
            self.remarks.lico_session_error = false;
            let checking = self
                .i18n
                .tf("remarks.lico_session_checking", &[("session", &session)]);
            self.status_line = checking.clone();
            self.remarks.lico_session_notice = Some(checking);
            self.async_ui
                .lico_verify_worker
                .request(self.workspace_dir.clone(), session);
            return;
        }
        self.async_ui.lico_verify_worker.cancel();
        self.remarks.lico_session_notice = None;
        self.remarks.lico_session_error = false;
        match set_remarks_lico_session_no_fsync(&self.workspace_dir, None) {
            Ok((_, sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                self.remarks.lico_session = None;
                self.remarks.lico_session_input.clear();
                self.record_remarks_disk_stamp();
                self.status_line = self.i18n.t("remarks.lico_session_cleared").to_string();
            }
            Err(e) => {
                self.status_line = format!("Failed to save Lico session: {e}");
            }
        }
    }

    fn newest_remark_matching_filter(&self) -> Option<usize> {
        let filt = RemarkBoardFilter::from_code(self.remarks.board_filter);
        self.remarks
            .items
            .iter()
            .enumerate()
            .rev()
            .find(|(_, e)| filt.matches_entry(&self.project, e))
            .map(|(i, _)| i)
    }

    pub(crate) fn prior_frame_cache_key(entry: &vcue_model::RemarkEntry) -> Option<String> {
        let vp = entry.context.video_path.as_deref()?.trim();
        if vp.is_empty() {
            return None;
        }
        let f = entry.context.local_frame.unwrap_or(0);
        Some(format!("{vp}@{f}"))
    }

    fn load_prior_remark_frame(&mut self, orig_idx: usize) {
        let Some(entry) = self.remarks.items.get(orig_idx).cloned() else {
            return;
        };
        if !remark_version_state(&self.project, &entry).is_prior() {
            return;
        }
        let Some(key) = Self::prior_frame_cache_key(&entry) else {
            return;
        };
        if self
            .remarks
            .prior_frame_cache
            .as_ref()
            .map(|(k, _)| k == &key)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(vp) = entry.context.video_path.as_deref() {
            let frame = entry.context.local_frame.unwrap_or(0);
            let fps = self.project.chapter.fps.max(1);
            if let Some(rgb) = decode_prior_video_frame(&self.workspace_dir, vp, frame, fps) {
                self.remarks.prior_frame_cache = Some((key, rgb));
            } else {
                self.remarks.prior_frame_cache = None;
            }
        }
    }

    /// Dispatch V8/V10/V16 Remarks actions. Returns `true` if handled.
    pub(crate) fn apply_remarks_action(&mut self, action: Action) -> bool {
        if self.apply_lico_picker_action(&action) {
            return true;
        }
        match action {
            Action::SubmitRemark => {
                self.action_submit_remark();
                true
            }
            Action::InsertVersionToRemark(take_id) => {
                self.action_insert_version_to_remark(&take_id);
                true
            }
            Action::CycleRemarkAbout => {
                self.remarks.selected_about = self.remarks.selected_about.next();
                true
            }
            Action::SaveLicoSession => {
                self.action_save_lico_session();
                true
            }
            Action::WatchRemarkRange(idx) => {
                self.action_watch_remark_range(idx);
                true
            }
            Action::ToggleRemarksDrawer => {
                self.remarks.show_drawer = !self.remarks.show_drawer;
                if self.remarks.show_drawer {
                    self.remarks.show_lico_picker = false;
                    self.remarks.scroll = 0;
                    self.remarks.board_page = 0;
                    self.refresh_remarks_from_disk();
                    self.remarks.expanded_remark = self.newest_remark_matching_filter();
                    if let Some(idx) = self.remarks.expanded_remark {
                        self.load_prior_remark_frame(idx);
                    }
                } else {
                    self.remarks.prior_frame_cache = None;
                }
                true
            }
            Action::OpenShotPriorRemarks => {
                self.remarks.show_drawer = true;
                self.remarks.board_filter = RemarkBoardFilter::Prior.code();
                self.remarks.board_page = 0;
                self.refresh_remarks_from_disk();
                let cur_sid = self.current_shot().map(|s| s.id.clone());
                let target_idx = cur_sid
                    .as_deref()
                    .and_then(|sid| {
                        self.remarks.items.iter().enumerate().rev().find(|(_, e)| {
                            e.context.shot_id.as_deref() == Some(sid)
                                && remark_version_state(&self.project, e).is_prior()
                        })
                    })
                    .map(|(i, _)| i)
                    .or_else(|| self.newest_remark_matching_filter());
                self.remarks.expanded_remark = target_idx;
                if let Some(idx) = target_idx {
                    self.load_prior_remark_frame(idx);
                }
                true
            }
            Action::ResolveRemark(orig_idx) => {
                self.action_resolve_remark(orig_idx);
                true
            }
            Action::CarryForwardRemark(orig_idx) => {
                self.action_carry_forward_remark(orig_idx);
                true
            }
            Action::RetryRemarkLico(orig_idx) => {
                self.action_retry_remark_lico(orig_idx);
                true
            }
            Action::RefreshRemarks => {
                self.refresh_remarks_from_disk();
                let c = self.remarks.items.len().to_string();
                self.status_line = self.i18n.tf("remarks.refreshed", &[("count", &c)]);
                true
            }
            Action::SetRemarksBoardFilter(code) => {
                self.remarks.board_filter = code.min(5);
                self.remarks.board_page = 0;
                self.remarks.expanded_remark = self.newest_remark_matching_filter();
                if let Some(idx) = self.remarks.expanded_remark {
                    self.load_prior_remark_frame(idx);
                }
                true
            }
            Action::SetRemarksBoardPage(page) => {
                self.remarks.board_page = page;
                self.remarks.expanded_remark = None;
                true
            }
            Action::ToggleRemarkDetail(orig_idx) => {
                if self.remarks.expanded_remark == Some(orig_idx) {
                    self.remarks.expanded_remark = None;
                } else if orig_idx < self.remarks.items.len() {
                    self.remarks.expanded_remark = Some(orig_idx);
                    self.load_prior_remark_frame(orig_idx);
                }
                true
            }
            Action::ScrollRemarks(delta) => {
                let next = (self.remarks.board_page as isize + delta as isize).max(0) as usize;
                self.remarks.board_page = next;
                self.remarks.expanded_remark = None;
                true
            }
            _ => false,
        }
    }

    fn action_resolve_remark(&mut self, orig_idx: usize) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(id) = self.remarks.items.get(orig_idx).map(|e| e.id.clone()) else {
            return;
        };
        match resolve_remark_no_fsync(&self.workspace_dir, &id) {
            Ok((entry, sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                self.refresh_remarks_from_disk();
                self.status_line = self
                    .i18n
                    .tf("remarks.prior.resolved_toast", &[("id", &entry.id)]);
            }
            Err(e) => {
                self.status_line = format!("Failed to resolve remark: {e}");
            }
        }
    }

    fn action_carry_forward_remark(&mut self, orig_idx: usize) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(old_id) = self.remarks.items.get(orig_idx).map(|e| e.id.clone()) else {
            return;
        };
        match carry_forward_remark_no_fsync(&self.workspace_dir, &old_id) {
            Ok((entry, sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                self.refresh_remarks_from_disk();
                if let Some(sess) = self
                    .remarks
                    .lico_session
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                {
                    spawn_lico_remark_send(self.workspace_dir.clone(), entry.id.clone(), sess);
                }
                self.remarks.board_filter = RemarkBoardFilter::All.code();
                self.remarks.board_page = 0;
                self.remarks.expanded_remark = self.remarks.items.len().checked_sub(1);
                self.remarks.prior_frame_cache = None;
                self.status_line = self.i18n.tf(
                    "remarks.prior.carried_toast",
                    &[("old", &old_id), ("new", &entry.id)],
                );
            }
            Err(e) => {
                self.status_line = format!("Failed to carry forward remark: {e}");
            }
        }
    }

    fn action_retry_remark_lico(&mut self, orig_idx: usize) {
        if self.is_demo || !self.project_loaded {
            return;
        }
        let Some(entry) = self.remarks.items.get(orig_idx).cloned() else {
            return;
        };
        let sess_override = self.remarks.lico_session.as_deref();
        match prepare_remark_for_lico_retry_no_fsync(&self.workspace_dir, &entry.id, sess_override)
        {
            Ok((Some((updated, sess)), sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                self.refresh_remarks_from_disk();
                spawn_lico_remark_send(self.workspace_dir.clone(), updated.id, sess.clone());
                self.status_line = self
                    .i18n
                    .tf("remarks.lico_sending", &[("session", &sess)]);
            }
            Ok((None, _)) => {
                self.refresh_remarks_from_disk();
            }
            Err(_) => {
                self.status_line = self.i18n.t("remarks.lico_retry_no_session").to_string();
            }
        }
    }

    fn action_submit_remark(&mut self) {
        if self.focused_text_input == Some(TextInputTarget::RemarkInput) {
            self.commit_active_ime_preedit_before_transition();
        }
        if self.is_demo {
            self.status_line = self.i18n.t("remarks.demo_blocked").to_string();
            return;
        }
        if !self.project_loaded {
            self.status_line = self.i18n.t("status.save_blocked").to_string();
            return;
        }
        let text = self.remarks.input_text.trim().to_string();
        if text.is_empty() {
            self.status_line = self.i18n.t("remarks.empty_err").to_string();
            return;
        }

        let ctx = self.build_current_remark_context();
        let ctx_tag = self.format_current_remark_context_tag();
        match add_remark_with_options_no_fsync(
            &self.workspace_dir,
            &text,
            ctx,
            Some(self.remarks.selected_about),
            None,
            Some(&self.project),
            true,
            true,
        ) {
            Ok((entry, store, sync_paths)) => {
                self.enqueue_remarks_fsync(sync_paths);
                self.remarks.input_text.clear();
                self.remarks.referenced_takes.clear();
                self.ime_preedit = None;
                if self.focused_text_input == Some(TextInputTarget::RemarkInput) {
                    self.focused_text_input = None;
                    self.text_cursor.reset_active();
                }
                self.remarks.lico_session_notice = None;
                self.remarks.items = store.remarks;
                let sess = store
                    .lico_session
                    .as_deref()
                    .and_then(normalize_lico_session_name);
                self.remarks.lico_session = sess.clone();
                if self.focused_text_input != Some(TextInputTarget::LicoSessionInput) {
                    self.remarks.lico_session_input = sess.clone().unwrap_or_default();
                }
                let max_sc = self.remarks.items.len().saturating_sub(1);
                self.remarks.scroll = self.remarks.scroll.min(max_sc);
                self.record_remarks_disk_stamp();

                if let Some(sess) = entry
                    .lico_session
                    .clone()
                    .or(sess)
                    .filter(|s| !s.trim().is_empty())
                {
                    spawn_lico_remark_send(
                        self.workspace_dir.clone(),
                        entry.id.clone(),
                        sess.clone(),
                    );
                    self.status_line = self
                        .i18n
                        .tf("remarks.lico_sending", &[("session", &sess)]);
                } else {
                    self.status_line = self
                        .i18n
                        .tf("remarks.saved", &[("id", &entry.id), ("ctx", &ctx_tag)]);
                }
            }
            Err(e) => {
                self.status_line = format!("Failed to save remark: {e}");
            }
        }
    }

    fn action_watch_remark_range(&mut self, idx: usize) {
        let Some(entry) = self.remarks.items.get(idx).cloned() else {
            return;
        };
        self.remarks.show_drawer = false;
        self.playing = false;
        self.audio_player.pause();
        self.clear_seam_loop();
        self.review.review_frame_accum = 0.0;

        let prev_tab = self.active_tab;
        self.active_tab = WorkbenchTab::Main;
        if prev_tab != WorkbenchTab::Main {
            self.restore_watch_loop_mode(prev_tab);
        }
        self.on_select_main_tab();

        let tl = self.chapter_timeline();
        if tl.is_empty() {
            return;
        }

        let shot_idx = entry.context.shot_id.as_deref().and_then(|sid| {
            self.project
                .chapter
                .shot_ids
                .iter()
                .position(|id| id == sid)
        });

        let target_range = match (
            entry.context.range_start_global,
            entry.context.range_end_global,
        ) {
            (Some(s), Some(e)) if s < e => Some((tl.clamp_global(s), tl.clamp_global(e))),
            _ => match (
                shot_idx,
                entry.context.range_start_frame,
                entry.context.range_end_frame,
            ) {
                (Some(si), Some(sf), Some(ef)) if sf < ef => {
                    let lo = tl.clamp_global(tl.global_of(si, sf));
                    let hi = tl.clamp_global(tl.global_of(si, ef));
                    (lo < hi).then_some((lo, hi))
                }
                _ => None,
            },
        };

        if let Some((lo, hi)) = target_range {
            self.review.review_range_start = Some(lo);
            self.review.review_range_end = Some(hi);
            self.review.review_loop_mode = ReviewLoopMode::Range {
                start_global: lo,
                end_global: hi,
            };
            self.review.watch_loop_mode = self.review.review_loop_mode;
            self.seek_review_global(lo, true);
            let formatted = format_review_ref(&tl, lo, Some((lo, hi)));
            self.status_line = self
                .i18n
                .tf("video.review.jumped", &[("ref", &formatted)]);
        } else {
            self.review.review_range_start = None;
            self.review.review_range_end = None;
            if matches!(self.review.review_loop_mode, ReviewLoopMode::Range { .. }) {
                self.review.review_loop_mode = ReviewLoopMode::Chapter;
            }
            self.review.watch_loop_mode = self.review.review_loop_mode;
            let target_g = if let Some(si) = shot_idx {
                let lf = entry.context.local_frame.unwrap_or(0);
                tl.clamp_global(tl.global_of(si, lf))
            } else if let Some(gf) = entry.context.global_frame {
                tl.clamp_global(gf)
            } else {
                0
            };
            self.seek_review_global(target_g, true);
            let formatted = format_review_ref(&tl, target_g, None);
            self.status_line = self
                .i18n
                .tf("video.review.jumped", &[("ref", &formatted)]);
        }
    }
}
