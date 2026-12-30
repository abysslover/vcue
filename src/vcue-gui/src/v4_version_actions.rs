//! Per-shot version list model and non-blocking preview / undoable selection actions.
//!
//! - Lists every `Take` for the active shot in newest-first order (by on-disk file mtime,
//!   breaking ties by descending project order). Since `Take` has no `created_at` field, the
//!   timestamp explicitly declares itself as file modification time, or `"모름"` / `"Unknown"`
//!   when unavailable.
//! - Clicking a version row (`Action::PreviewShotTake`) previews/plays it non-blockingly without
//!   mutating `selected_take_id`, `approved_take_id`, or workspace files.
//! - Clicking the dedicated `"이 버전 선택"` button (`Action::SelectTake`) updates
//!   `selected_take_id` with an undo snapshot while strictly preserving `approved_take_id`.

use crate::paint_remarks::unix_to_local_ymdhm;
use crate::state::WorkbenchState;
use crate::v4_text_cursor::{insert_text_at_cursor, normalized_selection};
use crate::workspace::resolve_workspace_path;
use std::fs;
use std::time::UNIX_EPOCH;
use vcue_audio::AudioSinkBackend;
use vcue_gui_primitives::controls::TextInputTarget;
use vcue_gui_primitives::text_edit_paint::floor_char_boundary;
use vcue_model::{QualityTier, RemarkTakeRef, Take, TakeOrigin};

/// User-facing origin classification for a shot take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotVersionOrigin {
    Imported,
    VcueGenerated,
    BatchQueue,
    Repair,
}

impl ShotVersionOrigin {
    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::Imported => "video.versions.origin_imported",
            Self::VcueGenerated => "video.versions.origin_vcue",
            Self::BatchQueue => "video.versions.origin_queue",
            Self::Repair => "video.versions.origin_repair",
        }
    }
}

/// View-model entry for one take in the per-shot version list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotVersionEntry {
    pub take_id: String,
    pub project_index: usize,
    pub file_mtime_secs: Option<i64>,
    pub file_mtime_nanos: Option<u128>,
    pub time_label: String,
    pub origin: ShotVersionOrigin,
    pub origin_label: String,
    pub seed: Option<u64>,
    pub seed_label: String,
    pub quality_tier: Option<QualityTier>,
    pub tier_label: String,
    pub is_selected: bool,
    pub is_approved: bool,
    pub is_previewing: bool,
}

/// Classify a `Take` into one of the four studio origins:
/// Imported (`가져옴`), VCUE Generated (`VCUE 생성`), Batch Queue (`대기열`), or Repair (`수리`).
pub fn classify_take_origin(take: &Take) -> ShotVersionOrigin {
    if take.origin == TakeOrigin::Repaired || take.repair_id.is_some() {
        return ShotVersionOrigin::Repair;
    }
    match take.origin {
        TakeOrigin::Imported => ShotVersionOrigin::Imported,
        TakeOrigin::Repaired => ShotVersionOrigin::Repair,
        TakeOrigin::Generated => {
            if take.id.contains("_batch_") || take.video.path.contains("_batch_") {
                ShotVersionOrigin::BatchQueue
            } else {
                ShotVersionOrigin::VcueGenerated
            }
        }
    }
}

fn format_local_mtime(secs: i64) -> Option<String> {
    let (yr, mo, da, hh, mm) = unix_to_local_ymdhm(secs)?;
    Some(format!("{yr:04}-{mo:02}-{da:02} {hh:02}:{mm:02}"))
}

fn format_short_local_mtime(secs: i64) -> Option<String> {
    let (_, mo, da, hh, mm) = unix_to_local_ymdhm(secs)?;
    Some(format!("{mo:02}-{da:02} {hh:02}:{mm:02}"))
}

impl WorkbenchState {
    /// Return every take belonging to the currently selected shot in newest-first order.
    /// Reads only file metadata (`stat`), never media payload bytes.
    pub fn shot_version_entries(&self) -> Vec<ShotVersionEntry> {
        let Some(shot) = self.current_shot() else {
            return Vec::new();
        };
        let active_preview_id = self.active_preview_take().map(|t| t.id.as_str());
        let mut rows = Vec::new();

        for (idx, take) in self.project.takes.iter().enumerate() {
            if take.shot_id != shot.id {
                continue;
            }
            let (file_mtime_secs, file_mtime_nanos) = if self.is_demo {
                (None, None)
            } else {
                let abs = resolve_workspace_path(&self.workspace_dir, &take.video.path);
                fs::metadata(&abs)
                    .ok()
                    .filter(|m| m.is_file())
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| (Some(d.as_secs() as i64), Some(d.as_nanos())))
                    .unwrap_or((None, None))
            };
            let time_label = match file_mtime_secs.and_then(format_local_mtime) {
                Some(ts) => self
                    .i18n
                    .tf("video.versions.time_mtime_fmt", &[("time", &ts)]),
                None => self.i18n.t("video.versions.time_unknown").to_string(),
            };
            let origin = classify_take_origin(take);
            let origin_label = self.i18n.t(origin.i18n_key()).to_string();
            let seed = take.recipe.as_ref().map(|r| r.seed);
            let seed_label = match seed {
                Some(s) => {
                    let s_str = s.to_string();
                    self.i18n
                        .tf("video.versions.seed_fmt", &[("seed", &s_str)])
                }
                None => self.i18n.t("video.versions.seed_none").to_string(),
            };
            let tier_text = match take.quality_tier {
                Some(tier) => self.tier_label(tier),
                None => self.i18n.t("video.tier_none"),
            };
            let tier_label = self
                .i18n
                .tf("video.versions.tier_fmt", &[("tier", tier_text)]);
            let is_selected = shot.selected_take_id.as_deref() == Some(take.id.as_str());
            let is_approved = shot.approved_take_id.as_deref() == Some(take.id.as_str());
            let is_previewing = active_preview_id == Some(take.id.as_str());

            rows.push(ShotVersionEntry {
                take_id: take.id.clone(),
                project_index: idx,
                file_mtime_secs,
                file_mtime_nanos,
                time_label,
                origin,
                origin_label,
                seed,
                seed_label,
                quality_tier: take.quality_tier,
                tier_label,
                is_selected,
                is_approved,
                is_previewing,
            });
        }

        // Newest-first: files with newer mtime first, then later-added project takes first.
        rows.sort_by(|a, b| {
            b.file_mtime_nanos
                .cmp(&a.file_mtime_nanos)
                .then_with(|| b.project_index.cmp(&a.project_index))
        });
        rows
    }

    /// Synchronize single-stream shot audio when switching/previewing versions in Tab `5. Video`.
    /// Cancels any competing BGM/chapter preview or async chapter mix, validates that the loaded
    /// WAV belongs to `shot_id` (not chapter mix, BGM candidate, or another shot), and either
    /// plays/restarts from `keep_frame` or pauses/clears cleanly.
    pub(crate) fn sync_shot_preview_audio_single_stream(
        &mut self,
        shot_id: &str,
        keep_frame: u32,
        start_playing: bool,
    ) {
        self.bgm_preview_playing = false;
        self.bgm_ui.is_chapter_mix = false;
        self.v0.chapter_audio_loaded = false;
        self.async_ui.chapter_mix_worker.cancel();

        let expected_fname = format!("shot_{shot_id}_mix.wav");
        let loaded_matches_shot = self.audio_player.loaded_wav_path().is_some_and(|p| {
            p.file_name().and_then(|n| n.to_str()) == Some(expected_fname.as_str())
        });
        if !loaded_matches_shot {
            self.async_ui.audio_player_dirty = true;
        }

        if !start_playing {
            if !loaded_matches_shot {
                self.audio_player.clear_source();
            } else {
                self.audio_player.pause();
            }
            return;
        }

        self.playing = true;
        self.review.review_frame_accum = 0.0;
        if self.review.review_speed.is_realtime() && !self.audio_muted {
            if self.is_demo || self.audio_player.state().backend == AudioSinkBackend::NullHeadless {
                if self.async_ui.audio_player_dirty || !loaded_matches_shot {
                    self.audio_player.clear_source();
                    self.async_ui.audio_player_dirty = false;
                }
            } else if self.async_ui.audio_player_dirty
                || !self.audio_player.has_loaded_audio()
                || !loaded_matches_shot
                || self.is_current_shot_audio_cache_stale()
            {
                self.refresh_shot_audio_player();
            }
            if self.audio_player.has_loaded_audio() {
                self.audio_player.set_muted(self.audio_muted);
                let _ = self.audio_player.play_from_frame(keep_frame);
            } else {
                self.audio_player.pause();
            }
        } else if !loaded_matches_shot {
            self.audio_player.clear_source();
            self.async_ui.audio_player_dirty = true;
        } else {
            self.audio_player.pause();
        }
    }

    /// Preview/play a take on the current shot ONLY: never mutates `selected_take_id`,
    /// `approved_take_id`, `dirty`, or on-disk project files. Uses async hash + decode so the
    /// window thread never blocks or reads media payload bytes.
    pub(crate) fn action_preview_shot_take(&mut self, take_id: &str) {
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        let Some(take) = self
            .project
            .take(take_id)
            .filter(|t| t.shot_id == shot.id)
            .cloned()
        else {
            return;
        };
        let max_f = take
            .frame_count
            .max(1)
            .min(shot.duration_frames.max(1))
            .saturating_sub(1);
        let keep_frame = self.playhead_frame.min(max_f);
        self.save_current_proxy_to_cache();
        self.compare_take_id = Some(take.id.clone());
        self.playhead_frame = keep_frame;
        self.history.playhead_frame = keep_frame;
        self.clear_seam_loop();
        self.clear_stale_review_range_for_shot(self.selected_shot);
        self.seek_sync_clock_for_local_frame(keep_frame);
        self.proxy_prefetcher.reset();
        let tampered = self.request_proxy_frame_async(keep_frame);
        if tampered {
            self.playing = false;
            self.sync_shot_preview_audio_single_stream(&shot.id, keep_frame, false);
            return;
        }
        self.request_selected_shot_first_frames_async();
        self.record_review_position();
        self.sync_shot_preview_audio_single_stream(&shot.id, keep_frame, true);

        let frame_s = keep_frame.to_string();
        self.status_line = if self.is_proxy_loading() {
            let loading = self.i18n.t("video.loading_preview").to_string();
            self.i18n.tf(
                "video.versions.status_preview_loading",
                &[("id", &take.id), ("loading", &loading), ("frame", &frame_s)],
            )
        } else {
            self.i18n.tf(
                "video.versions.status_preview",
                &[("id", &take.id), ("frame", &frame_s)],
            )
        };
    }

    /// Select a take as `shot.selected_take_id` via the dedicated `"이 버전 선택"` action:
    /// - Pushes an undo snapshot so `Ctrl+Z` / `Action::Undo` restores the prior selection.
    /// - Strictly preserves `shot.approved_take_id` unchanged.
    /// - Preserves `playhead_frame` (clamped only if the new take is shorter).
    /// - Uses async hash + decode + impact refresh so the UI thread stays responsive.
    pub(crate) fn action_select_shot_version(&mut self, take_id: &str) {
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        let Some(take) = self
            .project
            .take(take_id)
            .filter(|t| t.shot_id == shot.id)
            .cloned()
        else {
            self.status_line = format!("Take '{take_id}' not found for shot '{}'", shot.id);
            return;
        };
        let max_f = take
            .frame_count
            .max(1)
            .min(shot.duration_frames.max(1))
            .saturating_sub(1);
        let keep_frame = self.playhead_frame.min(max_f);
        let was_playing = self.playing;
        let selection_changed = shot.selected_take_id.as_deref() != Some(take.id.as_str());

        if selection_changed {
            let undo_label = self.i18n.tf(
                "video.versions.undo_select_fmt",
                &[("shot", &shot.id), ("id", &take.id)],
            );
            self.history.push_undo(undo_label, self.project.clone());
            if let Some(s) = self.project.shot_mut(&shot.id) {
                s.selected_take_id = Some(take.id.clone());
            }
        }

        self.save_current_proxy_to_cache();
        self.compare_take_id = Some(take.id.clone());
        self.playhead_frame = keep_frame;
        self.history.playhead_frame = keep_frame;
        self.clear_seam_loop();
        self.clear_stale_review_range_for_shot(self.selected_shot);
        self.review.review_frame_accum = 0.0;
        self.seek_sync_clock_for_local_frame(keep_frame);

        if selection_changed {
            self.note_non_text_mutation();
            self.refresh_change_impact_async();
            self.dirty = true;
            let _ = self.persist_workspace();
            if self.current_shot().is_some_and(|s| s.id == shot.id)
                && self
                    .project
                    .take(&take.id)
                    .is_some_and(|t| t.shot_id == shot.id)
            {
                self.compare_take_id = Some(take.id.clone());
            }
            self.playing = was_playing;
        }

        self.proxy_prefetcher.reset();
        let tampered = self.request_proxy_frame_async(keep_frame);
        self.request_selected_shot_first_frames_async();
        self.record_review_position();
        self.refresh_tier_summary();

        if tampered {
            self.playing = false;
            self.sync_shot_preview_audio_single_stream(&shot.id, keep_frame, false);
            return;
        }
        self.sync_shot_preview_audio_single_stream(&shot.id, keep_frame, self.playing);

        let frame_s = keep_frame.to_string();
        self.status_line = self.i18n.tf(
            "video.versions.status_selected",
            &[("id", &take.id), ("frame", &frame_s)],
        );
    }

    pub(crate) fn action_scroll_shot_versions(&mut self, delta: i32) {
        let count = self.shot_version_entries().len();
        let max_sc = count.saturating_sub(1);
        self.review.version_scroll =
            (self.review.version_scroll as isize + delta as isize).clamp(0, max_sc as isize)
                as usize;
    }

    /// Insert a human-readable reference to `take_id` into the Remark input without modifying
    /// `selected_take_id`, `approved_take_id`, `dirty`, or `vcue_project.json`.
    /// Focuses `TextInputTarget::RemarkInput`, places the cursor right after the inserted token,
    /// and tracks the referenced take(s) for `vcue_remarks.json` and Lico delivery.
    pub(crate) fn action_insert_version_to_remark(&mut self, take_id: &str) {
        let Some(shot) = self.current_shot().cloned() else {
            return;
        };
        let Some(take) = self
            .project
            .take(take_id)
            .filter(|t| t.shot_id == shot.id)
            .cloned()
        else {
            return;
        };

        let is_previewing = self
            .active_preview_take()
            .map(|t| t.id.as_str())
            == Some(take.id.as_str());
        let range_local = if is_previewing {
            let tl = self.chapter_timeline();
            self.active_review_range().and_then(|(rs_g, re_g)| {
                let sp = tl.span(self.selected_shot)?;
                if rs_g < sp.global_end_excl && re_g >= sp.global_start {
                    let max_f = sp.duration_frames.saturating_sub(1);
                    let sf = rs_g.saturating_sub(sp.global_start).min(max_f);
                    let ef = re_g.saturating_sub(sp.global_start).min(max_f);
                    (sf < ef).then_some((sf, ef))
                } else {
                    None
                }
            })
        } else {
            None
        };

        let file_mtime_secs = if self.is_demo {
            None
        } else {
            let abs = resolve_workspace_path(&self.workspace_dir, &take.video.path);
            fs::metadata(&abs)
                .ok()
                .filter(|m| m.is_file())
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
        };
        let origin_label = self.i18n.t(classify_take_origin(&take).i18n_key()).to_string();
        let mut meta_parts: Vec<String> = Vec::new();
        if is_previewing {
            if let Some((sf, ef)) = range_local {
                meta_parts.push(format!("f{sf}-{ef}"));
            } else {
                meta_parts.push(format!("f{}", self.playhead_frame));
            }
        }
        meta_parts.push(origin_label);
        if let Some(short_ts) = file_mtime_secs.and_then(format_short_local_mtime) {
            meta_parts.push(short_ts);
        }
        let token = format!("[{} / {} ({})]", shot.id, take.id, meta_parts.join(", "));

        if self.focused_text_input != Some(TextInputTarget::RemarkInput) {
            self.action_focus_text_input(TextInputTarget::RemarkInput);
        } else {
            self.commit_active_ime_preedit_before_transition();
            self.clamp_active_text_cursor();
        }

        let cur_text = self.remarks.input_text.clone();
        let cur_pos = floor_char_boundary(&cur_text, self.text_cursor.byte_pos);
        let (ins_lo, ins_hi) =
            normalized_selection(&cur_text, &self.text_cursor).unwrap_or((cur_pos, cur_pos));
        let need_lead_space = cur_text[..ins_lo]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace());
        let need_trail_space = !cur_text[ins_hi..]
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace());
        let mut snippet = String::new();
        if need_lead_space {
            snippet.push(' ');
        }
        snippet.push_str(&token);
        if need_trail_space {
            snippet.push(' ');
        }

        self.apply_text_edit_on_target(TextInputTarget::RemarkInput, |s, cur| {
            insert_text_at_cursor(s, cur, &snippet)
        });

        let take_ref = RemarkTakeRef {
            shot_id: Some(shot.id.clone()),
            take_id: take.id.clone(),
            video_path: Some(take.video.path.clone()),
            local_frame: if is_previewing {
                Some(self.playhead_frame)
            } else {
                None
            },
            range_start_frame: if is_previewing {
                range_local.map(|(s, _)| s)
            } else {
                None
            },
            range_end_frame: if is_previewing {
                range_local.map(|(_, e)| e)
            } else {
                None
            },
        };
        if let Some(existing) = self
            .remarks
            .referenced_takes
            .iter_mut()
            .find(|r| r.take_id == take_ref.take_id)
        {
            if take_ref.local_frame.is_some() {
                existing.local_frame = take_ref.local_frame;
                existing.range_start_frame = take_ref.range_start_frame;
                existing.range_end_frame = take_ref.range_end_frame;
            }
            if existing.video_path.is_none() {
                existing.video_path = take_ref.video_path;
            }
        } else {
            self.remarks.referenced_takes.push(take_ref);
        }

        if self.remarks.lico_session_notice.is_none()
            && !self.async_ui.lico_verify_worker.is_busy()
        {
            self.status_line = self
                .i18n
                .tf("video.versions.status_inserted_remark", &[("id", &take.id)]);
        }
    }
}
