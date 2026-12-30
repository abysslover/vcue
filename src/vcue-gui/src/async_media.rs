//! Non-blocking background workers for `vcue-gui` disk-heavy operations.
use crate::async_startup::StartupWorkers;
pub(crate) use crate::chapter_mix_worker::{
    write_chapter_mix_atomic, ChapterMixDone, ChapterMixRequest, ChapterMixWorker,
};
use crate::disk_save_guard::{FsyncQueue, WorkspaceFsyncWorker};
use crate::disk_watch::{is_lock_busy_err, SAVE_RETRY_INTERVAL};
use crate::lico_sessions_worker::LicoSessionsWorker;
use crate::lico_verify_worker::LicoVerifyWorker;
use crate::state_types::DiskFileStamp;
use crate::workspace::load_bounded_png_thumbnail;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use vcue_core::{save_v4_history_merging_disk_no_fsync, HistoryDiskUpdate};
use vcue_model::{ChangeImpactReport, FileRef, ProjectV4};
use vcue_splice::RgbFrame;

/// Recorded external disk transition (`base -> disk`) tagged with a monotonic history `epoch`
/// so subsequent Undo/Redo operations preserve externally added takes/repairs/selections in O(1)
/// during hot-reload (no eager reading of `work/history/snap_*.json` on the UI thread).
#[derive(Debug, Clone)]
pub(crate) struct ExternalDiskDiff {
    pub epoch: u64,
    pub base: ProjectV4,
    pub disk: ProjectV4,
}

/// Bundled non-blocking UI worker state kept on `WorkbenchState` so `state.rs` stays lean.
pub(crate) struct AsyncUiState {
    pub impact_worker: ChangeImpactWorker,
    pub first_frame_worker: FirstFrameWorker,
    pub history_save_worker: HistorySaveWorker,
    /// Declared AFTER `history_save_worker` so `Drop` drains history writes before joining fsync.
    pub fsync_worker: WorkspaceFsyncWorker,
    pub chapter_mix_worker: ChapterMixWorker,
    pub lico_verify_worker: LicoVerifyWorker,
    pub lico_sessions_worker: LicoSessionsWorker,
    pub startup_workers: StartupWorkers,
    pub proxy_loading_take_id: Option<String>,
    pub pending_project_reload_stamp: Option<DiskFileStamp>,
    pub pending_project_reload_at: Option<Instant>,
    pub pending_workspace_save: bool,
    pub next_save_retry_at: Option<Instant>,
    pub audio_player_dirty: bool,
    pub preserve_live_audio_once: bool,
    pub external_diff_log: Vec<ExternalDiskDiff>,
    pub fsync_status_line_text: Option<String>,
}

impl AsyncUiState {
    pub fn new() -> Self {
        let fsync_worker = WorkspaceFsyncWorker::new();
        let history_save_worker = HistorySaveWorker::new(fsync_worker.queue());
        Self {
            impact_worker: ChangeImpactWorker::new(),
            first_frame_worker: FirstFrameWorker::new(),
            history_save_worker,
            fsync_worker,
            chapter_mix_worker: ChapterMixWorker::new(),
            lico_verify_worker: LicoVerifyWorker::new(),
            lico_sessions_worker: LicoSessionsWorker::new(),
            startup_workers: StartupWorkers::new(),
            proxy_loading_take_id: None,
            pending_project_reload_stamp: None,
            pending_project_reload_at: None,
            pending_workspace_save: false,
            next_save_retry_at: None,
            audio_player_dirty: false,
            preserve_live_audio_once: false,
            external_diff_log: Vec::new(),
            fsync_status_line_text: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.impact_worker.is_busy()
            || self.first_frame_worker.is_busy()
            || self.history_save_worker.is_busy()
            || self.history_save_worker.has_deferred_update()
            || self.fsync_worker.needs_poll()
            || self.chapter_mix_worker.is_busy()
            || self.lico_verify_worker.is_busy()
            || self.lico_sessions_worker.is_busy()
            || self.startup_workers.is_busy()
            || self.pending_project_reload_stamp.is_some()
            || self.pending_workspace_save
    }
}

pub(crate) const MAX_ASYNC_FIRST_FRAME_THUMBS: usize = 8;
pub(crate) const ASYNC_FIRST_FRAME_THUMB_DIM: u32 = 240;
pub(crate) const ASYNC_FALLBACK_FIRST_FRAME_DIM: u32 = vcue_splice::HD_PREVIEW_MAX_WIDTH;

struct ImpactRequest {
    req_id: u64,
    workspace_dir: PathBuf,
    project: ProjectV4,
    cancel: Arc<AtomicBool>,
}

enum ImpactCmd {
    Compute(ImpactRequest),
    Shutdown,
}

pub(crate) struct ImpactDone {
    pub req_id: u64,
    pub report: ChangeImpactReport,
}

pub(crate) struct ChangeImpactWorker {
    tx: Option<Sender<ImpactCmd>>,
    rx: Receiver<ImpactDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
    active_cancel: Option<Arc<AtomicBool>>,
    test_delay_ms: Arc<AtomicU64>,
}

impl ChangeImpactWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<ImpactCmd>();
        let (tx_done, rx) = mpsc::channel::<ImpactDone>();
        let test_delay_ms = Arc::new(AtomicU64::new(0));
        let delay_worker = Arc::clone(&test_delay_ms);

        let handle = thread::Builder::new()
            .name("vcue-impact-worker".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let ImpactCmd::Compute(mut req) = cmd else {
                        break;
                    };
                    let mut shutdown = false;
                    while let Ok(next) = rx_cmd.try_recv() {
                        match next {
                            ImpactCmd::Compute(newer) => req = newer,
                            ImpactCmd::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                    let dms = delay_worker.load(Ordering::Relaxed);
                    if dms > 0 {
                        sleep_with_cancel(Duration::from_millis(dms), &req.cancel);
                    }
                    if req.cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let Some(report) = req
                        .project
                        .compute_change_impact_on_disk_cancellable(&req.workspace_dir, &req.cancel)
                    {
                        if !req.cancel.load(Ordering::SeqCst) {
                            let _ = tx_done.send(ImpactDone {
                                req_id: req.req_id,
                                report,
                            });
                        }
                    }
                }
            })
            .ok();

        Self {
            tx: Some(tx),
            rx,
            handle,
            req_id: 0,
            in_flight: None,
            active_cancel: None,
            test_delay_ms,
        }
    }

    pub fn set_test_delay(&self, delay: Duration) {
        self.test_delay_ms
            .store(delay.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn cancel(&mut self) {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.active_cancel = None;
        self.in_flight = None;
        while self.rx.try_recv().is_ok() {}
    }

    pub fn request(&mut self, workspace_dir: PathBuf, project: ProjectV4) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        let id = self.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(ImpactCmd::Compute(ImpactRequest {
                req_id: id,
                workspace_dir,
                project,
                cancel,
            }));
        }
        id
    }

    pub fn try_recv(&mut self) -> Option<ImpactDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            if done.req_id == self.req_id {
                if self.in_flight == Some(done.req_id) {
                    self.in_flight = None;
                }
                latest = Some(done);
            }
        }
        latest
    }
}

impl Drop for ChangeImpactWorker {
    fn drop(&mut self) {
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ImpactCmd::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct FirstFrameRequest {
    req_id: u64,
    workspace_dir: PathBuf,
    shot_id: String,
    thumbs: Vec<(String, FileRef)>,
    fallback: Option<FileRef>,
    cancel: Arc<AtomicBool>,
}

enum FirstFrameCmd {
    Load(FirstFrameRequest),
    Shutdown,
}

pub(crate) struct FirstFrameDone {
    pub req_id: u64,
    pub shot_id: String,
    pub thumbs: BTreeMap<String, RgbFrame>,
    pub fallback: Option<RgbFrame>,
}

pub(crate) struct FirstFrameWorker {
    tx: Option<Sender<FirstFrameCmd>>,
    rx: Receiver<FirstFrameDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
    active_cancel: Option<Arc<AtomicBool>>,
    test_delay_ms: Arc<AtomicU64>,
}

impl FirstFrameWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<FirstFrameCmd>();
        let (tx_done, rx) = mpsc::channel::<FirstFrameDone>();
        let test_delay_ms = Arc::new(AtomicU64::new(0));
        let delay_worker = Arc::clone(&test_delay_ms);

        let handle = thread::Builder::new()
            .name("vcue-first-frame-worker".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let FirstFrameCmd::Load(mut req) = cmd else {
                        break;
                    };
                    let mut shutdown = false;
                    while let Ok(next) = rx_cmd.try_recv() {
                        match next {
                            FirstFrameCmd::Load(newer) => req = newer,
                            FirstFrameCmd::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                    let dms = delay_worker.load(Ordering::Relaxed);
                    if dms > 0 {
                        sleep_with_cancel(Duration::from_millis(dms), &req.cancel);
                    }
                    if req.cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    let mut thumbs = BTreeMap::new();
                    for (cid, fref) in req.thumbs.iter().take(MAX_ASYNC_FIRST_FRAME_THUMBS) {
                        if req.cancel.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Some(t) = load_bounded_png_thumbnail(
                            &req.workspace_dir,
                            fref,
                            ASYNC_FIRST_FRAME_THUMB_DIM,
                        ) {
                            thumbs.insert(cid.clone(), t);
                        }
                    }
                    if req.cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    let fallback = req.fallback.as_ref().and_then(|fref| {
                        load_bounded_png_thumbnail(
                            &req.workspace_dir,
                            fref,
                            ASYNC_FALLBACK_FIRST_FRAME_DIM,
                        )
                    });
                    if !req.cancel.load(Ordering::SeqCst) {
                        let _ = tx_done.send(FirstFrameDone {
                            req_id: req.req_id,
                            shot_id: req.shot_id,
                            thumbs,
                            fallback,
                        });
                    }
                }
            })
            .ok();

        Self {
            tx: Some(tx),
            rx,
            handle,
            req_id: 0,
            in_flight: None,
            active_cancel: None,
            test_delay_ms,
        }
    }

    pub fn set_test_delay(&self, delay: Duration) {
        self.test_delay_ms
            .store(delay.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn cancel(&mut self) {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.active_cancel = None;
        self.in_flight = None;
        while self.rx.try_recv().is_ok() {}
    }

    pub fn request(
        &mut self,
        workspace_dir: PathBuf,
        shot_id: String,
        thumbs: Vec<(String, FileRef)>,
        fallback: Option<FileRef>,
    ) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        let id = self.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(FirstFrameCmd::Load(FirstFrameRequest {
                req_id: id,
                workspace_dir,
                shot_id,
                thumbs,
                fallback,
                cancel,
            }));
        }
        id
    }

    pub fn try_recv(&mut self) -> Option<FirstFrameDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            if done.req_id == self.req_id {
                if self.in_flight == Some(done.req_id) {
                    self.in_flight = None;
                }
                latest = Some(done);
            }
        }
        latest
    }
}

impl Drop for FirstFrameWorker {
    fn drop(&mut self) {
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(FirstFrameCmd::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub(crate) fn sleep_with_cancel(dur: Duration, cancel: &AtomicBool) {
    let deadline = std::time::Instant::now() + dur;
    while std::time::Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let step = Duration::from_millis(10)
            .min(deadline.saturating_duration_since(std::time::Instant::now()));
        if !step.is_zero() {
            thread::sleep(step);
        }
    }
}

const HISTORY_WORKER_LOCK_TIMEOUT: Duration = Duration::from_millis(50);

struct HistorySaveShared {
    pending: Option<(PathBuf, HistoryDiskUpdate)>,
    deferred: Option<(PathBuf, HistoryDiskUpdate, Instant)>,
    writing: bool,
    shutdown: bool,
    last_error: Option<String>,
}

/// Coalescing background `vcue_history.json` writer so Watch position auto-saves, `SelectShot`,
/// and seam-loop completions NEVER stall the UI thread on synchronous disk I/O or `fsync()`,
/// while acquiring `work/.vcue_workspace.lock` and merging into on-disk history safely.
pub(crate) struct HistorySaveWorker {
    state: Arc<(Mutex<HistorySaveShared>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl HistorySaveWorker {
    pub fn new(fsync_queue: FsyncQueue) -> Self {
        let state = Arc::new((
            Mutex::new(HistorySaveShared {
                pending: None,
                deferred: None,
                writing: false,
                shutdown: false,
                last_error: None,
            }),
            Condvar::new(),
        ));
        let st2 = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("vcue-history-save".to_string())
            .spawn(move || loop {
                let task = {
                    let (lock, cv) = &*st2;
                    let Ok(mut g) = lock.lock() else {
                        break;
                    };
                    while g.pending.is_none() && !g.shutdown {
                        let Ok(ng) = cv.wait(g) else {
                            return;
                        };
                        g = ng;
                    }
                    if let Some((ws_dir, mut pending_upd)) = g.pending.take() {
                        if let Some((def_dir, mut def_upd, _)) = g.deferred.take() {
                            if def_dir == ws_dir {
                                def_upd.merge_newer(pending_upd);
                                pending_upd = def_upd;
                            }
                        }
                        g.writing = true;
                        Some((ws_dir, pending_upd))
                    } else if g.shutdown {
                        break;
                    } else {
                        None
                    }
                };
                if let Some((ws_dir, update)) = task {
                    let res = save_v4_history_merging_disk_no_fsync(
                        &ws_dir,
                        &update,
                        HISTORY_WORKER_LOCK_TIMEOUT,
                    );
                    let mut lock_deferred = false;
                    let err_msg = match res {
                        Ok(sync_paths) => {
                            if !sync_paths.is_empty() {
                                fsync_queue.request(sync_paths);
                            }
                            None
                        }
                        Err(e) if is_lock_busy_err(&e) => {
                            lock_deferred = true;
                            None
                        }
                        Err(e) => Some(format!("history save failed: {e}")),
                    };
                    let (lock, cv) = &*st2;
                    if let Ok(mut g) = lock.lock() {
                        if lock_deferred {
                            let mut combined = update;
                            if g.pending.as_ref().is_some_and(|(p_dir, _)| *p_dir == ws_dir) {
                                if let Some((_, newer_pending)) = g.pending.take() {
                                    combined.merge_newer(newer_pending);
                                }
                            }
                            let next_at = Instant::now() + SAVE_RETRY_INTERVAL;
                            match g.deferred {
                                Some((ref prev_dir, ref mut prev_upd, ref mut prev_at))
                                    if *prev_dir == ws_dir =>
                                {
                                    prev_upd.merge_newer(combined);
                                    *prev_at = next_at;
                                }
                                _ => {
                                    g.deferred = Some((ws_dir, combined, next_at));
                                }
                            }
                        } else if let Some(e) = err_msg {
                            g.last_error = Some(e);
                        }
                        g.writing = false;
                        cv.notify_all();
                    }
                }
            })
            .ok();
        Self { state, handle }
    }

    pub fn request(&self, workspace_dir: PathBuf, update: HistoryDiskUpdate) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            let merged = match g.deferred.take() {
                Some((d, mut prev, _)) if d == workspace_dir => {
                    prev.merge_newer(update);
                    prev
                }
                _ => update,
            };
            match g.pending {
                Some((ref prev_dir, ref mut prev_upd)) if *prev_dir == workspace_dir => {
                    prev_upd.merge_newer(merged);
                }
                _ => {
                    g.pending = Some((workspace_dir, merged));
                }
            }
            cv.notify_all();
        }
    }

    /// Re-defer an update for non-blocking background retry and quit flush (preserving any
    /// already-deferred fields for the same workspace).
    pub fn defer_update(&self, workspace_dir: PathBuf, update: HistoryDiskUpdate) {
        let (lock, _) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            let next_at = Instant::now() + SAVE_RETRY_INTERVAL;
            match g.deferred {
                Some((ref prev_dir, ref mut prev_upd, ref mut prev_at))
                    if *prev_dir == workspace_dir =>
                {
                    prev_upd.merge_newer(update);
                    *prev_at = next_at;
                }
                _ => {
                    g.deferred = Some((workspace_dir, update, next_at));
                }
            }
        }
    }

    pub fn is_busy(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .map(|g| g.pending.is_some() || g.writing)
            .unwrap_or(false)
    }

    pub fn has_deferred_update(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock().map(|g| g.deferred.is_some()).unwrap_or(false)
    }

    /// Re-enqueue a lock-deferred history update once its retry interval has elapsed.
    pub fn retry_deferred_if_due(&self) -> bool {
        let (lock, cv) = &*self.state;
        let Ok(mut g) = lock.lock() else {
            return false;
        };
        if g.writing || g.pending.is_some() {
            return false;
        }
        let due = g
            .deferred
            .as_ref()
            .is_some_and(|(_, _, next_at)| Instant::now() >= *next_at);
        if !due {
            return false;
        }
        if let Some((ws_dir, upd, _)) = g.deferred.take() {
            g.pending = Some((ws_dir, upd));
            cv.notify_all();
            return true;
        }
        false
    }

    /// Wait for any in-flight write to finish, then atomically drain and coalesce any
    /// deferred + pending updates for `workspace_dir` so inline/quit saves never drop them.
    pub fn drain_coalesced_and_wait(
        &self,
        workspace_dir: &std::path::Path,
    ) -> Option<HistoryDiskUpdate> {
        let (lock, cv) = &*self.state;
        let Ok(mut g) = lock.lock() else {
            return None;
        };
        while g.writing {
            let Ok(ng) = cv.wait(g) else {
                return None;
            };
            g = ng;
        }
        let mut out = if g.deferred.as_ref().is_some_and(|(d, _, _)| d == workspace_dir) {
            g.deferred.take().map(|(_, u, _)| u)
        } else {
            g.deferred = None;
            None
        };
        if g.pending.as_ref().is_some_and(|(d, _)| d == workspace_dir) {
            if let Some((_, p)) = g.pending.take() {
                match out {
                    Some(ref mut prev) => prev.merge_newer(p),
                    None => out = Some(p),
                }
            }
        } else {
            g.pending = None;
        }
        out
    }

    pub fn take_last_error(&self) -> Option<String> {
        let (lock, _) = &*self.state;
        lock.lock().ok().and_then(|mut g| g.last_error.take())
    }

    pub fn flush_blocking(&self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            while g.pending.is_some() || g.writing {
                let Ok(ng) = cv.wait(g) else {
                    break;
                };
                g = ng;
            }
        }
    }

    /// Discard any queued older history-only save and wait if one is currently mid-write,
    /// so a newer full workspace save (`persist_workspace_merging_disk`) can never be overwritten.
    pub fn cancel_pending_and_wait(&self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            g.pending = None;
            g.deferred = None;
            while g.writing {
                let Ok(ng) = cv.wait(g) else {
                    break;
                };
                g = ng;
            }
        }
    }
}

impl Drop for HistorySaveWorker {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            if let Ok(mut g) = lock.lock() {
                g.shutdown = true;
                cv.notify_all();
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
