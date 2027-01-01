//! Non-blocking background task polling, proxy prefetch scheduling, and result application
//! for `WorkbenchState` (split from `bg_worker.rs` to stay cleanly under the 800-line limit).

use crate::bg_worker::{
    ActiveBgJob, BgJobKind, BgJobResult, CACHED_TAKE_MAX_BYTES, HD_PREFETCH_CHUNK_FRAMES,
    PREFETCH_CHUNK_FRAMES, PROXY_RING_CAPACITY_FRAMES, PROXY_RING_MAX_BYTES,
    SEAM_LOOP_RING_CAPACITY_FRAMES, SEAM_LOOP_RING_MAX_BYTES,
};
use crate::state::{ExportSummary, SeamLoopMode, WorkbenchState};
use crate::workspace::resolve_workspace_path;
use std::thread;
use std::time::{Duration, Instant};
use vcue_core::merge_detached_splice_in_memory;
use vcue_model::{sha256_file, Take};
use vcue_splice::{
    resolve_preview_dimensions_for_video, FrameRingBuffer, ProxyDecoder, ProxyFrameWindow,
    PROXY_HEIGHT, PROXY_WIDTH,
};

pub(crate) const TAMPERED_CANDIDATE_MSG: &str =
    "Candidate video file was modified on disk (SHA-256 mismatch)";

const MAX_PROXY_CACHE_TAKES: usize = 2;

fn rebuild_ring_with_budget(win: &mut ProxyFrameWindow, max_frames: usize, max_bytes: usize) {
    let indices = win.ring.frame_indices();
    let keep_start = indices.len().saturating_sub(max_frames);
    let mut rebuilt = FrameRingBuffer::new(max_frames, max_bytes);
    for idx in &indices[keep_start..] {
        if let Some(frame) = win.ring.get(*idx) {
            rebuilt.push(*idx, frame.clone());
        }
    }
    win.ring = rebuilt;
}

fn trim_window_to_standard_budget(win: &mut ProxyFrameWindow) {
    if win.ring.max_frames() <= PROXY_RING_CAPACITY_FRAMES
        && win.ring.max_bytes() <= PROXY_RING_MAX_BYTES
    {
        return;
    }
    rebuild_ring_with_budget(win, PROXY_RING_CAPACITY_FRAMES, PROXY_RING_MAX_BYTES);
}

fn trim_window_to_cached_budget(win: &mut ProxyFrameWindow) {
    if win.ring.max_frames() <= PROXY_RING_CAPACITY_FRAMES
        && win.ring.max_bytes() <= CACHED_TAKE_MAX_BYTES
    {
        return;
    }
    rebuild_ring_with_budget(win, PROXY_RING_CAPACITY_FRAMES, CACHED_TAKE_MAX_BYTES);
}

fn expand_window_to_active_budget(win: &mut ProxyFrameWindow) {
    if win.ring.max_frames() == PROXY_RING_CAPACITY_FRAMES
        && win.ring.max_bytes() == PROXY_RING_MAX_BYTES
    {
        return;
    }
    rebuild_ring_with_budget(win, PROXY_RING_CAPACITY_FRAMES, PROXY_RING_MAX_BYTES);
}

fn window_uses_hd_frames(win: &ProxyFrameWindow) -> bool {
    win.ring
        .frame_indices()
        .first()
        .and_then(|idx| win.ring.get(*idx))
        .is_some_and(|f| f.width > PROXY_WIDTH || f.height > PROXY_HEIGHT)
}

pub(crate) fn window_chunk_frames(win: &ProxyFrameWindow) -> u32 {
    if window_uses_hd_frames(win) {
        HD_PREFETCH_CHUNK_FRAMES
    } else {
        PREFETCH_CHUNK_FRAMES
    }
}

/// Returns `true` if pushing `incoming` frames (with known per-frame byte sizes) into FIFO
/// `ring` would evict `keep_frame`.
pub(crate) fn would_evict_frame(
    ring: &FrameRingBuffer,
    keep_frame: u32,
    incoming_frames: &[(u32, usize)],
) -> bool {
    let mut order: Vec<(u32, usize)> = ring
        .frame_indices()
        .into_iter()
        .filter_map(|idx| ring.get(idx).map(|f| (idx, f.pixels.len())))
        .collect();
    if !order.iter().any(|(idx, _)| *idx == keep_frame) {
        return false;
    }
    let max_frames = ring.max_frames();
    let max_bytes = ring.max_bytes();
    let mut cur_bytes: usize = order.iter().map(|(_, b)| *b).sum();
    for &(in_idx, in_bytes) in incoming_frames {
        if let Some(pos) = order.iter().position(|(idx, _)| *idx == in_idx) {
            cur_bytes = cur_bytes.saturating_sub(order.remove(pos).1);
        }
        if in_bytes > max_bytes {
            return true;
        }
        while !order.is_empty()
            && (order.len() >= max_frames || cur_bytes.saturating_add(in_bytes) > max_bytes)
        {
            let (ev_idx, ev_bytes) = order.remove(0);
            cur_bytes = cur_bytes.saturating_sub(ev_bytes);
            if ev_idx == keep_frame {
                return true;
            }
        }
        order.push((in_idx, in_bytes));
        cur_bytes = cur_bytes.saturating_add(in_bytes);
    }
    false
}

impl WorkbenchState {
    pub fn proxy_prefetch_req_id(&self) -> u64 {
        self.proxy_prefetcher.current_req_id()
    }

    pub fn proxy_ring_indices(&self) -> Vec<u32> {
        self.proxy_window
            .as_ref()
            .map(|w| w.ring.frame_indices())
            .unwrap_or_default()
    }

    pub(crate) fn active_chunk_align_for(
        &self,
        take_id: &str,
        video_path: &std::path::Path,
        in_frame: u32,
    ) -> u32 {
        self.proxy_window
            .as_ref()
            .filter(|w| {
                self.proxy_take_id.as_deref() == Some(take_id)
                    && w.video_path == video_path
                    && self.proxy_in_frame == in_frame
            })
            .map(window_chunk_frames)
            .unwrap_or(HD_PREFETCH_CHUNK_FRAMES)
    }
    pub fn has_active_bg_job(&self) -> bool {
        self.bg_job.is_some()
    }

    pub fn active_bg_job_label(&self) -> Option<&str> {
        self.bg_job.as_ref().map(|j| j.label_ko.as_str())
    }

    pub(crate) fn cancel_active_bg_job(&mut self) -> bool {
        if let Some(ref job) = self.bg_job {
            job.request_cancel();
            return true;
        }
        false
    }

    pub(crate) fn start_bg_job(&mut self, job: ActiveBgJob) {
        let label = job.label_ko.clone();
        self.bg_job = Some(job);
        if !self.is_demo && self.project_loaded {
            self.history.interrupted_job_note = Some(label);
            self.persist_history_fast();
        }
    }

    pub(crate) fn invalidate_take_hash_cache(&mut self, take_id: &str) {
        self.take_hash_cache.remove(take_id);
    }

    /// Verify a take's MP4 file exists on disk AND matches `take.video.sha256`.
    /// Cached by `(take_id, video_path, mtime_nanos, file_len, expected_sha256)` so repeated
    /// checks stay `< 0.02ms`, while any disk modification triggers immediate re-hashing.
    pub(crate) fn verify_take_video_hash_on_disk(&mut self, take: &Take) -> bool {
        if self.is_demo {
            return true;
        }
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        let Some((mtime_nanos, file_len, cached)) = self.lookup_take_hash_cache(take, &video_path)
        else {
            self.take_hash_cache.remove(&take.id);
            return false;
        };
        if let Some(ok) = cached {
            return ok;
        }
        let ok = sha256_file(&video_path)
            .map(|h| h == take.video.sha256)
            .unwrap_or(false);
        self.take_hash_cache.insert(
            take.id.clone(),
            (video_path, mtime_nanos, file_len, take.video.sha256.clone(), ok),
        );
        ok
    }

    pub(crate) fn clear_proxy_for_take(&mut self, take_id: &str) {
        self.proxy_cache.retain(|(id, _, _)| id != take_id);
        if self.proxy_take_id.as_deref() == Some(take_id) {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
        }
    }

    pub(crate) fn save_current_proxy_to_cache(&mut self) {
        let Some(tid) = self.proxy_take_id.take() else {
            self.proxy_window = None;
            return;
        };
        let Some(mut win) = self.proxy_window.take() else {
            return;
        };
        if !win.video_path.is_file() || win.ring.is_empty() {
            return;
        }
        trim_window_to_cached_budget(&mut win);
        let in_frame = self.proxy_in_frame;
        self.proxy_cache
            .retain(|(id, inf, _)| !(id == &tid && *inf == in_frame));
        while self.proxy_cache.len() >= MAX_PROXY_CACHE_TAKES {
            self.proxy_cache.remove(0);
        }
        self.proxy_cache.push((tid, in_frame, win));
    }

    pub(crate) fn trim_active_proxy_after_seam_loop(&mut self) {
        if let Some(ref mut win) = self.proxy_window {
            trim_window_to_standard_budget(win);
        }
    }

    /// Restore cached proxy window for the active take in `< 1ms` if present and still on disk,
    /// otherwise return `false`. Clears `proxy_window` if the take's MP4 file is missing on disk.
    pub(crate) fn try_restore_cached_proxy_for_active(&mut self, frame: u32) -> bool {
        let Some(take) = self.active_preview_take().cloned() else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            return true;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        if !video_path.is_file() || !self.verify_take_video_hash_on_disk(&take) {
            self.proxy_cache.retain(|(id, _, _)| id != &take.id);
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            if video_path.is_file() {
                self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
            }
            return true;
        }
        if let Some(pos) = self.proxy_cache.iter().position(|(id, inf, win)| {
            id == &take.id && *inf == take.in_frame && win.video_path == video_path
        }) {
            let (tid, inf, mut win) = self.proxy_cache.remove(pos);
            expand_window_to_active_budget(&mut win);
            self.proxy_window = Some(win);
            self.proxy_take_id = Some(tid);
            self.proxy_in_frame = inf;
            self.maybe_request_proxy_prefetch(frame);
            return true;
        }
        false
    }

    /// Ensure all frames in `[start..=end]` of the active seam loop are decoded from the real
    /// candidate MP4 on disk (or cleared if the candidate MP4 is missing/unreadable).
    pub(crate) fn ensure_seam_loop_window(&mut self, start: u32, end: u32) {
        let Some(take) = self.active_preview_take().cloned() else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            return;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        if !video_path.is_file() || !self.verify_take_video_hash_on_disk(&take) {
            self.proxy_cache.retain(|(id, _, _)| id != &take.id);
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            if video_path.is_file() {
                self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
            }
            return;
        }
        if self.proxy_take_id.as_deref() != Some(take.id.as_str()) {
            self.save_current_proxy_to_cache();
            self.try_restore_cached_proxy_for_active(start);
        }
        let total = take.frame_count.max(self.current_shot_frames()).max(1);
        let lo = start.min(total.saturating_sub(1));
        let hi = end.min(total.saturating_sub(1)).max(lo);
        let span = hi.saturating_sub(lo).saturating_add(1);
        let all_cached = self.proxy_window.as_ref().is_some_and(|w| {
            self.proxy_take_id.as_deref() == Some(take.id.as_str())
                && w.video_path == video_path
                && self.proxy_in_frame == take.in_frame
                && (lo..=hi).all(|f| w.ring.get(f).is_some())
        });
        if all_cached {
            return;
        }

        let fps = self.project.chapter.fps.max(1);
        let Ok(decoder) = ProxyDecoder::open_with_in_frame(&video_path, total, take.in_frame)
        else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            return;
        };
        let decode_count = span.min(SEAM_LOOP_RING_CAPACITY_FRAMES as u32);
        let (hd_w, hd_h) = resolve_preview_dimensions_for_video(&video_path);
        let hd_bytes = (decode_count as usize)
            .saturating_mul(hd_w as usize)
            .saturating_mul(hd_h as usize)
            .saturating_mul(3);
        let (dec_w, dec_h) = if hd_bytes <= SEAM_LOOP_RING_MAX_BYTES {
            (hd_w, hd_h)
        } else {
            (PROXY_WIDTH, PROXY_HEIGHT)
        };
        let decoder = decoder.with_dimensions(dec_w, dec_h);
        match decoder.decode_window(lo, decode_count) {
            Ok(frames) if !frames.is_empty() => {
                let mut ring = FrameRingBuffer::new(
                    SEAM_LOOP_RING_CAPACITY_FRAMES,
                    SEAM_LOOP_RING_MAX_BYTES,
                );
                let mut end_f = lo;
                for pf in frames {
                    end_f = end_f.max(pf.frame_index.saturating_add(1));
                    ring.push(pf.frame_index, pf.into_rgb_frame());
                }
                self.proxy_window = Some(ProxyFrameWindow {
                    ring,
                    start_frame: lo,
                    end_frame: end_f,
                    video_path,
                    fps,
                });
                self.proxy_take_id = Some(take.id);
                self.proxy_in_frame = take.in_frame;
            }
            _ => {
                self.proxy_window = None;
                self.proxy_take_id = None;
            }
        }
    }

    /// Synchronously decode the proxy chunk containing `frame` (respecting `Take.in_frame`),
    /// then immediately enqueue background prefetch of the next chunk so playback has zero stalls.
    pub(crate) fn ensure_proxy_frame_sync(&mut self, frame: u32) {
        let Some(take) = self.active_preview_take().cloned() else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            return;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        if !video_path.is_file() || !self.verify_take_video_hash_on_disk(&take) {
            self.proxy_cache.retain(|(id, _, _)| id != &take.id);
            self.proxy_window = None;
            self.proxy_take_id = None;
            self.proxy_in_frame = 0;
            if video_path.is_file() {
                self.status_line = TAMPERED_CANDIDATE_MSG.to_string();
            }
            return;
        }
        if self.proxy_take_id.as_deref() != Some(take.id.as_str()) {
            self.save_current_proxy_to_cache();
            if self.try_restore_cached_proxy_for_active(frame)
                && self
                    .proxy_window
                    .as_ref()
                    .is_some_and(|w| w.ring.get(frame).is_some())
            {
                return;
            }
        }
        if let Some(ref win) = self.proxy_window {
            if self.proxy_take_id.as_deref() == Some(take.id.as_str())
                && win.video_path == video_path
                && self.proxy_in_frame == take.in_frame
                && win.ring.get(frame).is_some()
            {
                self.maybe_request_proxy_prefetch(frame);
                return;
            }
        }
        let fps = self.project.chapter.fps.max(1);
        let total = take.frame_count.max(self.current_shot_frames()).max(1);
        let clamped = frame.min(total.saturating_sub(1));
        let (pw, ph) = resolve_preview_dimensions_for_video(&video_path);
        let chunk_frames = if pw > PROXY_WIDTH || ph > PROXY_HEIGHT {
            HD_PREFETCH_CHUNK_FRAMES
        } else {
            PREFETCH_CHUNK_FRAMES
        };
        let win_start = (clamped / chunk_frames) * chunk_frames;
        let count = total
            .saturating_sub(win_start)
            .min(chunk_frames)
            .max(1);

        let Ok(decoder) = ProxyDecoder::open_with_in_frame(&video_path, total, take.in_frame)
        else {
            self.proxy_window = None;
            self.proxy_take_id = None;
            return;
        };
        let decoder = decoder.with_dimensions(pw, ph);
        if let Ok(frames) = decoder.decode_window(win_start, count) {
            let mut ring =
                FrameRingBuffer::new(PROXY_RING_CAPACITY_FRAMES, PROXY_RING_MAX_BYTES);
            let mut end_f = win_start;
            for pf in frames {
                end_f = end_f.max(pf.frame_index.saturating_add(1));
                ring.push(pf.frame_index, pf.into_rgb_frame());
            }
            self.proxy_window = Some(ProxyFrameWindow {
                ring,
                start_frame: win_start,
                end_frame: end_f,
                video_path,
                fps,
            });
            self.proxy_take_id = Some(take.id);
            self.proxy_in_frame = take.in_frame;
            self.maybe_request_proxy_prefetch(clamped);
        } else {
            self.proxy_window = None;
            self.proxy_take_id = None;
        }
    }

    /// Non-blocking prefetch trigger for upcoming playback frames (never blocks `tick_playback`).
    pub(crate) fn maybe_request_proxy_prefetch(&mut self, cur_frame: u32) {
        let Some(take) = self.active_preview_take().cloned() else {
            return;
        };
        let video_path = resolve_workspace_path(&self.workspace_dir, &take.video.path);
        if !video_path.is_file() {
            return;
        }
        let total = take.frame_count.max(self.current_shot_frames()).max(1);
        let (range_lo, range_hi) = match self.seam_loop {
            SeamLoopMode::Before { start, end } | SeamLoopMode::After { start, end } => {
                let lo = start.min(total.saturating_sub(1));
                let hi = end.min(total.saturating_sub(1)).max(lo);
                (lo, hi)
            }
            SeamLoopMode::None => (0, total.saturating_sub(1)),
        };

        let ring_has = |f: u32| -> bool {
            self.proxy_window.as_ref().is_some_and(|w| {
                self.proxy_take_id.as_deref() == Some(take.id.as_str())
                    && w.video_path == video_path
                    && self.proxy_in_frame == take.in_frame
                    && w.ring.get(f).is_some()
            })
        };

        let active_win = self.proxy_window.as_ref().filter(|w| {
            self.proxy_take_id.as_deref() == Some(take.id.as_str())
                && w.video_path == video_path
                && self.proxy_in_frame == take.in_frame
        });
        let known_chunk = active_win.map(window_chunk_frames);
        let active_chunk = known_chunk.unwrap_or(PREFETCH_CHUNK_FRAMES);
        let chunk_align = known_chunk.unwrap_or(HD_PREFETCH_CHUNK_FRAMES);

        let target_frame = if !ring_has(cur_frame) {
            cur_frame
        } else if !self.playing {
            // While paused on a decoded frame, never eagerly prefetch wrapped/next chunks
            // that could waste decode cycles or evict `cur_frame` from the bounded ring.
            return;
        } else {
            // Check forward frames in chronological order (next frame first so partial tail
            // chunks like 240..243 on a 243-frame HD take are never jumped over), and refuse
            // any lookahead chunk that would evict `cur_frame`.
            let span = range_hi.saturating_sub(range_lo).saturating_add(1).max(1);
            let rel_cur = cur_frame.saturating_sub(range_lo) % span;
            let candidates = [
                range_lo + ((rel_cur + 1) % span),
                range_lo + ((rel_cur + (active_chunk / 2).max(1)) % span),
                range_lo + ((rel_cur + active_chunk) % span),
            ];
            let est_frame_bytes = active_win
                .and_then(|w| w.ring.frame_indices().first().and_then(|i| w.ring.get(*i)))
                .map(|f| f.pixels.len())
                .unwrap_or(0);
            let Some(picked) = candidates.into_iter().find(|&cand| {
                if ring_has(cand) {
                    return false;
                }
                let cs = (cand / chunk_align) * chunk_align;
                let cnt = total.saturating_sub(cs).min(active_chunk).max(1);
                if let Some(w) = active_win {
                    if est_frame_bytes > 0 {
                        let incoming: Vec<(u32, usize)> =
                            (cs..cs.saturating_add(cnt)).map(|i| (i, est_frame_bytes)).collect();
                        if would_evict_frame(&w.ring, cur_frame, &incoming) {
                            return false;
                        }
                    }
                }
                true
            }) else {
                return;
            };
            picked
        };

        // When take resolution isn't known yet, align to HD_PREFETCH_CHUNK_FRAMES (4) so
        // if the worker clamps an HD take from 8 -> 4 frames, `target_frame` is still covered.
        let chunk_start = (target_frame / chunk_align) * chunk_align;
        let count = total
            .saturating_sub(chunk_start)
            .min(active_chunk)
            .max(1);
        let verify_req = self
            .lookup_take_hash_cache(&take, &video_path)
            .and_then(|(m, l, cached)| {
                (cached.is_none() && !self.is_demo).then(|| (m, l, take.video.sha256.clone()))
            });
        self.proxy_prefetcher.request(
            &take.id,
            &video_path,
            verify_req,
            total,
            take.in_frame,
            chunk_start,
            count,
        );
    }

    /// Non-blocking poll of proxy prefetch/hash workers, async impact/first-frame workers,
    /// deferred workspace save retries, and active background heavy jobs.
    pub fn poll_background_tasks(&mut self) -> bool {
        let mut changed = self.poll_async_media_workers();

        if let Some(done) = self.async_ui.lico_sessions_worker.try_recv() {
            self.handle_lico_sessions_done(done);
            changed = true;
        }

        // 2. Check active background heavy job completion
        let outcome = if let Some(ref job) = self.bg_job {
            job.rx.try_recv().ok()
        } else {
            None
        };
        if let Some(res) = outcome {
            let finished_kind = self.bg_job.as_ref().map(|j| j.kind);
            if let Some(mut job) = self.bg_job.take() {
                job.finish_join();
            }
            self.apply_bg_job_result(finished_kind, res);
            changed = true;
        }

        changed
    }

    fn apply_bg_job_result(&mut self, kind: Option<BgJobKind>, res: BgJobResult) {
        self.history.interrupted_job_note = None;
        match res {
            BgJobResult::AnchorsLoaded { before, after } => {
                self.persist_history_only();
                let bc = before.len();
                let ac = after.len();
                self.anchor_before_candidates = before;
                self.anchor_after_candidates = after;
                self.show_anchor_picker = bc > 0 || ac > 0;
                self.status_line = format!(
                    "Loaded clean anchor candidates (before {bc}, after {ac}) - click to select (no auto-lock)"
                );
            }
            BgJobResult::CandidateBuilt { detached } => {
                let old_project = self.project.clone();
                let old_history = self.history.clone();
                let (report, outcome) = match merge_detached_splice_in_memory(
                    &mut self.project,
                    &mut self.history,
                    detached,
                )
                .and_then(|r| {
                    let outcome = self.persist_workspace_or_defer()?;
                    Ok((r, outcome))
                }) {
                    Ok(pair) => pair,
                    Err(e) => {
                        self.project = old_project;
                        self.history = old_history;
                        self.persist_history_only();
                        self.status_line = format!("수리 후보 병합 실패: {e}");
                        return;
                    }
                };
                self.note_non_text_mutation();
                self.save_current_proxy_to_cache();
                self.compare_take_id = Some(report.candidate_take_id.clone());
                self.clear_seam_loop();
                self.refresh_tier_summary();
                self.refresh_change_impact_async();
                let deferred = outcome == crate::disk_watch::PersistOutcome::DeferredWaitingLock;
                self.dirty = deferred;
                let mock_prefix = if kind == Some(BgJobKind::MockRepairCandidate) {
                    "(Mock) "
                } else {
                    ""
                };
                self.refresh_auto_saved_note();
                self.request_proxy_frame_async(self.playhead_frame);
                let entry_tag = if report.entry_seam.passed {
                    "PASS"
                } else {
                    "WARN"
                };
                let exit_note = match report.exit_seam {
                    Some(ref ex) => format!(
                        ", after seam {:.1}dB({})",
                        ex.min_overlap_psnr_db,
                        if ex.passed { "PASS" } else { "WARN" }
                    ),
                    None => String::new(),
                };
                let warn_tail = if !report.seam_passed {
                    " | Seam warning acknowledgement required"
                } else {
                    ""
                };
                let lock_tail = if deferred {
                    format!(" | {}", self.i18n.t("status.save_waiting_lock"))
                } else {
                    String::new()
                };
                self.status_line = format!(
                    "{mock_prefix}Spliced candidate '{}' ({}f, before seam {:.1}dB({entry_tag}){exit_note}{warn_tail}{lock_tail})",
                    report.candidate_take_id,
                    report.out_frame_count,
                    report.entry_seam.min_overlap_psnr_db
                );
            }
            BgJobResult::MockShotVideoBuilt { result } => {
                let undo_label = if result.is_promote {
                    format!(
                        "(목업) 샷 등급 승격: {} -> {}",
                        result.shot_title,
                        result.tier.label_ko()
                    )
                } else {
                    format!(
                        "(목업) 샷 영상 생성: {} ({})",
                        result.shot_title,
                        result.tier.label_ko()
                    )
                };
                let prev = self.project.clone();
                if let Err(e) = self.project.append_take(result.take.clone()) {
                    self.persist_history_only();
                    self.status_line = format!("(목업) 샷 영상 병합 실패: {e}");
                    return;
                }
                self.history.push_undo(undo_label, prev);
                if let Some(s) = self.project.shot_mut(&result.shot_id) {
                    if result.is_promote && !s.quality_tier.meets(result.tier) {
                        s.quality_tier = result.tier;
                    }
                    s.selected_take_id = Some(result.take.id.clone());
                }
                self.history.tag_last_undo_created_media(&self.project);
                self.note_non_text_mutation();
                if self.current_shot().is_some_and(|s| s.id == result.shot_id) {
                    self.save_current_proxy_to_cache();
                    self.compare_take_id = Some(result.take.id.clone());
                }
                self.refresh_tier_summary();
                self.request_proxy_frame_async(self.playhead_frame);
                self.dirty = true;
                let _ = self.persist_workspace();
                self.refresh_change_impact_async();
                self.status_line = if result.is_promote {
                    format!(
                        "(Mock) Promoted shot '{}' to {} (take {})",
                        result.shot_title,
                        self.tier_label(result.tier),
                        result.take.id
                    )
                } else {
                    format!(
                        "(Mock) Generated {} video for shot '{}' (take {})",
                        self.tier_label(result.tier),
                        result.shot_title,
                        result.take.id
                    )
                };
            }
            BgJobResult::ExportDone { report, is_draft } => {
                self.persist_history_only();
                let tag = if is_draft {
                    "DraftPreview export complete"
                } else {
                    "FinalMaster export complete"
                };
                self.status_line = format!(
                    "{tag}: {} ({} / {}f, verified_ok={})",
                    report.output_mp4.display(),
                    report.probed_frames,
                    report.total_frames,
                    report.verified_ok
                );
                self.export_summary = Some(ExportSummary {
                    output_mp4: report.output_mp4,
                    audio_mix_wav: Some(report.master_wav),
                    probed_frames: report.probed_frames,
                    expected_frames: report.total_frames,
                    voice_count: report.voice_count,
                    bgm_count: report.bgm_count,
                    verified_ok: report.verified_ok,
                });
            }
            BgJobResult::Cancelled { label_ko } => {
                self.persist_history_only();
                if matches!(
                    kind,
                    Some(BgJobKind::ExportChapter | BgJobKind::ExportDraftPreview)
                ) {
                    self.export_summary = None;
                }
                self.status_line = self.i18n.tf("status.bg_cancelled", &[("label", &label_ko)]);
            }
            BgJobResult::Failed { label_ko, error } => {
                self.persist_history_only();
                if matches!(
                    kind,
                    Some(BgJobKind::ExportChapter | BgJobKind::ExportDraftPreview)
                ) {
                    self.export_summary = None;
                }
                self.status_line = format!("{label_ko} failed: {error}");
            }
        }
    }

    /// Blockingly wait for any active background job, proxy hash/decode, or async impact/thumb
    /// worker to finish (for CLI & headless tests).
    pub fn wait_for_background_jobs(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(90);
        while (self.bg_job.is_some()
            || self.proxy_prefetcher.is_busy()
            || self.async_ui.impact_worker.is_busy()
            || self.async_ui.first_frame_worker.is_busy()
            || self.async_ui.chapter_mix_worker.is_busy()
            || self.async_ui.lico_verify_worker.is_busy()
            || self.async_ui.lico_sessions_worker.is_busy())
            && Instant::now() < deadline
        {
            if !self.poll_background_tasks() {
                thread::sleep(Duration::from_millis(5));
            }
        }
        self.poll_background_tasks();
        self.flush_background_fsync();
    }
}
