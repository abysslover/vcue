//! Non-blocking background workers for `vcue-gui` disk-heavy operations that must NEVER run on
//! the interactive window thread:
//! 1. `ChangeImpactWorker`: coalescing worker running `ProjectV4::compute_change_impact_on_disk`
//!    with monotonic `req_id` staleness rejection so hot-reloads never freeze on 300+ MiB SHA-256.
//! 2. `FirstFrameWorker`: coalescing worker decoding bounded first-frame / fallback PNG thumbnails
//!    off the window thread with monotonic `req_id` staleness rejection.

use crate::disk_save_guard::{FsyncQueue, WorkspaceFsyncWorker};
use crate::lico_verify_worker::LicoVerifyWorker;
use crate::state_types::DiskFileStamp;
use crate::workspace::load_bounded_png_thumbnail;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use vcue_audio::sync::{build_chapter_audio_mix_with_gains, BgmMixSpan, VoiceMixSpan};
use vcue_model::{ChangeImpactReport, FileRef, ProjectHistoryV4, ProjectV4};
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
            || self.fsync_worker.needs_poll()
            || self.chapter_mix_worker.is_busy()
            || self.lico_verify_worker.is_busy()
            || self.pending_project_reload_stamp.is_some()
            || self.pending_workspace_save
    }
}

pub(crate) const MAX_ASYNC_FIRST_FRAME_THUMBS: usize = 8;
pub(crate) const ASYNC_FIRST_FRAME_THUMB_DIM: u32 = 240;
pub(crate) const ASYNC_FALLBACK_FIRST_FRAME_DIM: u32 = 672;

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

struct HistorySaveShared {
    pending: Option<(PathBuf, ProjectHistoryV4)>,
    writing: bool,
    shutdown: bool,
    last_error: Option<String>,
}

/// Coalescing background `vcue_history.json` writer so `SelectShot` and seam-loop completion
/// NEVER stall the UI thread on synchronous `fsync()`.
pub(crate) struct HistorySaveWorker {
    state: Arc<(Mutex<HistorySaveShared>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl HistorySaveWorker {
    pub fn new(fsync_queue: FsyncQueue) -> Self {
        let state = Arc::new((
            Mutex::new(HistorySaveShared {
                pending: None,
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
                    if let Some(t) = g.pending.take() {
                        g.writing = true;
                        Some(t)
                    } else if g.shutdown {
                        break;
                    } else {
                        None
                    }
                };
                if let Some((path, hist)) = task {
                    let res = hist.save_atomic_no_fsync(&path);
                    let mut sync_paths = Vec::new();
                    let err_msg = match res {
                        Ok((_, snaps)) => {
                            if !snaps.is_empty() {
                                if let Some(p) = path.parent() {
                                    sync_paths.extend(snaps);
                                    sync_paths.push(p.join("work/history"));
                                }
                            }
                            if let Some(p) = path.parent() {
                                sync_paths.push(p.to_path_buf());
                            }
                            sync_paths.push(path);
                            None
                        }
                        Err(e) => Some(format!("history save failed: {e}")),
                    };
                    if !sync_paths.is_empty() {
                        fsync_queue.request(sync_paths);
                    }
                    let (lock, cv) = &*st2;
                    if let Ok(mut g) = lock.lock() {
                        if let Some(e) = err_msg {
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

    pub fn request(&self, path: PathBuf, history: ProjectHistoryV4) {
        let (lock, cv) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            g.pending = Some((path, history));
            cv.notify_all();
        }
    }

    pub fn is_busy(&self) -> bool {
        let (lock, _) = &*self.state;
        lock.lock()
            .map(|g| g.pending.is_some() || g.writing)
            .unwrap_or(false)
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

static CHAPTER_MIX_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Build a chapter preview mix WAV into a sibling temporary file and atomically rename it into
/// `mix_path` so concurrent or cancelled background mixes never overwrite another key's file or
/// leave partial WAVs on disk. Returns `Ok(false)` if cancelled before rename.
pub(crate) fn write_chapter_mix_atomic(
    total_sec: f64,
    voice_spans: &[VoiceMixSpan],
    bgm_spans: &[BgmMixSpan],
    voice_gain: f32,
    bgm_gain: f32,
    mix_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<bool, String> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Ok(false);
    }
    if let Some(parent) = mix_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create preview_audio dir: {e}"))?;
    }
    let seq = CHAPTER_MIX_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = mix_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("chapter_bgm_preview_mix.wav");
    let tmp_path = mix_path.with_file_name(format!(".{fname}.tmp.{}.{seq}", std::process::id()));
    let build_res = build_chapter_audio_mix_with_gains(
        total_sec.max(0.2),
        48_000,
        voice_spans,
        bgm_spans,
        voice_gain,
        bgm_gain,
        &tmp_path,
    );
    if let Err(e) = build_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        let _ = std::fs::remove_file(&tmp_path);
        return Ok(false);
    }
    if let Err(e) = std::fs::rename(&tmp_path, mix_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("rename chapter mix wav: {e}"));
    }
    Ok(true)
}

pub(crate) struct ChapterMixRequest {
    pub req_id: u64,
    pub input_key: String,
    pub track_key: (bool, i32, bool, i32),
    pub target_frame: u32,
    pub total_sec: f64,
    pub voice_spans: Vec<VoiceMixSpan>,
    pub bgm_spans: Vec<BgmMixSpan>,
    pub voice_gain: f32,
    pub bgm_gain: f32,
    pub mix_path: PathBuf,
    pub cancel: Arc<AtomicBool>,
}

enum ChapterMixCmd {
    Build(ChapterMixRequest),
    Shutdown,
}

pub(crate) struct ChapterMixDone {
    pub req_id: u64,
    pub input_key: String,
    pub track_key: (bool, i32, bool, i32),
    pub target_frame: u32,
    pub mix_path: Option<PathBuf>,
}

/// Coalescing background worker for full-chapter audio mixing so clicking the chapter strip on
/// multi-minute projects never stalls the UI thread for 5–9 seconds.
pub(crate) struct ChapterMixWorker {
    tx: Option<Sender<ChapterMixCmd>>,
    rx: Receiver<ChapterMixDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
    active_cancel: Option<Arc<AtomicBool>>,
}

impl ChapterMixWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<ChapterMixCmd>();
        let (tx_done, rx) = mpsc::channel::<ChapterMixDone>();
        let handle = thread::Builder::new()
            .name("vcue-chapter-mix".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let ChapterMixCmd::Build(mut req) = cmd else {
                        break;
                    };
                    let mut shutdown = false;
                    while let Ok(next) = rx_cmd.try_recv() {
                        match next {
                            ChapterMixCmd::Build(newer) => req = newer,
                            ChapterMixCmd::Shutdown => {
                                shutdown = true;
                                break;
                            }
                        }
                    }
                    if shutdown {
                        break;
                    }
                    if req.cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    let wrote = write_chapter_mix_atomic(
                        req.total_sec,
                        &req.voice_spans,
                        &req.bgm_spans,
                        req.voice_gain,
                        req.bgm_gain,
                        &req.mix_path,
                        Some(&req.cancel),
                    )
                    .unwrap_or(false);
                    if !req.cancel.load(Ordering::SeqCst) {
                        let _ = tx_done.send(ChapterMixDone {
                            req_id: req.req_id,
                            input_key: req.input_key,
                            track_key: req.track_key,
                            target_frame: req.target_frame,
                            mix_path: wrote.then_some(req.mix_path),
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
        }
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

    pub fn request(&mut self, mut req: ChapterMixRequest) -> u64 {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));
        req.req_id = self.req_id;
        req.cancel = cancel;
        let id = req.req_id;
        if let Some(ref tx) = self.tx {
            self.in_flight = Some(id);
            let _ = tx.send(ChapterMixCmd::Build(req));
        }
        id
    }

    pub fn try_recv(&mut self) -> Option<ChapterMixDone> {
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

impl Drop for ChapterMixWorker {
    fn drop(&mut self) {
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ChapterMixCmd::Shutdown);
        }
        // Detach without blocking Drop on a multi-second audio mix so closing the window is instant.
        let _ = self.handle.take();
    }
}
