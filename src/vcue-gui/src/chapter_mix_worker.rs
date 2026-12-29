//! Coalescing background worker for full-chapter audio mixing (`vcue-chapter-mix`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};
use vcue_audio::sync::{build_chapter_audio_mix_with_gains, BgmMixSpan, VoiceMixSpan};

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

struct ChapterMixTestGate {
    hold: bool,
    shutdown: bool,
    last_build_thread_id: Option<ThreadId>,
}

/// Coalescing background worker for full-chapter audio mixing so clicking the chapter strip on
/// multi-minute projects never stalls the UI thread for 5-9 seconds.
pub(crate) struct ChapterMixWorker {
    tx: Option<Sender<ChapterMixCmd>>,
    rx: Receiver<ChapterMixDone>,
    handle: Option<JoinHandle<()>>,
    req_id: u64,
    in_flight: Option<u64>,
    active_cancel: Option<Arc<AtomicBool>>,
    test_gate: Arc<(Mutex<ChapterMixTestGate>, Condvar)>,
}

impl ChapterMixWorker {
    pub fn new() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<ChapterMixCmd>();
        let (tx_done, rx) = mpsc::channel::<ChapterMixDone>();
        let test_gate = Arc::new((
            Mutex::new(ChapterMixTestGate {
                hold: false,
                shutdown: false,
                last_build_thread_id: None,
            }),
            Condvar::new(),
        ));
        let gate2 = Arc::clone(&test_gate);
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
                    {
                        let (lock, cv) = &*gate2;
                        if let Ok(mut g) = lock.lock() {
                            g.last_build_thread_id = Some(thread::current().id());
                            cv.notify_all();
                            while g.hold && !g.shutdown && !req.cancel.load(Ordering::SeqCst) {
                                let Ok(ng) = cv.wait(g) else {
                                    return;
                                };
                                g = ng;
                            }
                            if g.shutdown {
                                break;
                            }
                        }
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
            test_gate,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn set_test_hold(&self, hold: bool) {
        let (lock, cv) = &*self.test_gate;
        if let Ok(mut g) = lock.lock() {
            g.hold = hold;
            cv.notify_all();
        }
    }

    pub fn last_build_thread_id(&self) -> Option<ThreadId> {
        let (lock, _) = &*self.test_gate;
        lock.lock().ok().and_then(|g| g.last_build_thread_id)
    }

    pub fn wait_for_build_thread_id(&self, timeout: Duration) -> Option<ThreadId> {
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.test_gate;
        let Ok(mut g) = lock.lock() else {
            return None;
        };
        while g.last_build_thread_id.is_none() && !g.shutdown {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let Ok((ng, _)) = cv.wait_timeout(g, rem) else {
                return None;
            };
            g = ng;
        }
        g.last_build_thread_id
    }

    pub fn cancel(&mut self) {
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.active_cancel = None;
        self.in_flight = None;
        let (lock, cv) = &*self.test_gate;
        if lock.lock().is_ok() {
            cv.notify_all();
        }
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
        let (lock, cv) = &*self.test_gate;
        if lock.lock().is_ok() {
            cv.notify_all();
        }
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
        {
            let (lock, cv) = &*self.test_gate;
            if let Ok(mut g) = lock.lock() {
                g.shutdown = true;
                g.hold = false;
                cv.notify_all();
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(ChapterMixCmd::Shutdown);
        }
        // Detach without blocking Drop on a multi-second audio mix so closing the window is instant.
        let _ = self.handle.take();
    }
}
