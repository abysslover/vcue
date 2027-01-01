//! Non-blocking background workers for `vcue-gui`:
//! 1. `ProxyPrefetcher`: single dedicated worker thread decoding upcoming 672x384 proxy
//!    windows via `ProxyDecoder::open_with_in_frame` + `decode_window_cancellable` so
//!    `tick_playback()` never blocks on `ffmpeg`.
//! 2. `ActiveBgJob`: cancellable background worker for heavy jobs (anchor extraction,
//!    candidate splicing, mock repair bridge synthesis, and chapter MP4 export) with real
//!    `Arc<AtomicBool>` `ffmpeg` child-process killing.

use crate::async_media::sleep_with_cancel;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use vcue_core::{
    export_v4_chapter_with_mode, run_repair_splice_detached, DetachedSpliceResult, ExportMode,
    V4ExportReport,
};
use vcue_model::{sha256_file, FileRef, ProjectV4, QualityTier, Recipe, RepairAfter, Take, TakeOrigin};
use vcue_splice::{
    extract_anchor_candidates_with_in_frame, find_ffmpeg_bin, kill_tracked_process_group,
    resolve_preview_dimensions_for_video, synthesize_repair_bridge_mp4, synthesize_shot_mp4,
    AnchorCandidateFrame, ProxyFrame, SpliceError, StreamingProxyDecoder, SynthTierStyle,
    SynthVisualSpec, PROXY_HEIGHT, PROXY_WIDTH, STREAM_MAX_FORWARD_DRAIN_FRAMES,
};

pub const PREFETCH_CHUNK_FRAMES: u32 = 8;
pub const HD_PREFETCH_CHUNK_FRAMES: u32 = 4;
pub const PROXY_RING_CAPACITY_FRAMES: usize = 16;
pub const PROXY_RING_MAX_BYTES: usize = 24 * 1024 * 1024;
pub const CACHED_TAKE_MAX_BYTES: usize = 12 * 1024 * 1024;
pub const SEAM_LOOP_RING_CAPACITY_FRAMES: usize = 52;
pub const SEAM_LOOP_RING_MAX_BYTES: usize = 42 * 1024 * 1024;

struct PrefetchRequest {
    gen_id: u64,
    req_id: u64,
    take_id: String,
    video_path: PathBuf,
    expected_sha256: Option<(u64, u64, String)>,
    total_frames: u32,
    in_frame: u32,
    start_frame: u32,
    count: u32,
    cancel: Arc<AtomicBool>,
}

enum PrefetchCmd {
    Decode(PrefetchRequest),
    Reset,
    Shutdown,
}

pub(crate) enum PrefetchDone {
    Decoded { gen_id: u64, req_id: u64, take_id: String, video_path: PathBuf, verified_hash: Option<(u64, u64, String)>, in_frame: u32, start_frame: u32, frames: Vec<ProxyFrame> },
    Tampered { gen_id: u64, req_id: u64, take_id: String, video_path: PathBuf, mtime_nanos: u64, file_len: u64, expected_sha256: String },
    Failed { gen_id: u64, req_id: u64, take_id: String },
}

impl PrefetchDone {
    pub fn gen_id(&self) -> u64 {
        match self {
            Self::Decoded { gen_id, .. } | Self::Tampered { gen_id, .. } | Self::Failed { gen_id, .. } => *gen_id,
        }
    }

    pub fn req_id(&self) -> u64 {
        match self {
            Self::Decoded { req_id, .. } | Self::Tampered { req_id, .. } | Self::Failed { req_id, .. } => *req_id,
        }
    }
}

/// Dedicated single-thread persistent streaming proxy prefetcher with instant generation
/// cancellation and background SHA-256 verification (never hashing or decoding on UI thread).
pub(crate) struct ProxyPrefetcher {
    tx: Option<Sender<PrefetchCmd>>,
    rx: Receiver<PrefetchDone>,
    handle: Option<JoinHandle<()>>,
    gen_id: u64,
    req_id: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    active_decode_pid: Arc<Mutex<Option<u32>>>,
    in_flight: Option<(u64, String, PathBuf, u32, u32)>,
    test_delay_ms: Arc<AtomicU64>,
}

impl ProxyPrefetcher {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PrefetchCmd>();
        let (done_tx, done_rx) = mpsc::channel::<PrefetchDone>();
        let test_delay_ms = Arc::new(AtomicU64::new(0));
        let delay_worker = Arc::clone(&test_delay_ms);
        let active_decode_pid = Arc::new(Mutex::new(None));
        let pid_worker = Arc::clone(&active_decode_pid);

        let handle = thread::Builder::new()
            .name("vcue-proxy-prefetch".to_string())
            .spawn(move || {
                let mut streamer: Option<StreamingProxyDecoder> = None;
                while let Ok(cmd) = cmd_rx.recv() {
                    let (mut pending_req, mut saw_reset, mut shutdown) = match cmd {
                        PrefetchCmd::Decode(r) => (Some(r), false, false),
                        PrefetchCmd::Reset => (None, true, false),
                        PrefetchCmd::Shutdown => (None, false, true),
                    };
                    while !shutdown {
                        match cmd_rx.try_recv() {
                            Ok(PrefetchCmd::Decode(newer)) => pending_req = Some(newer),
                            Ok(PrefetchCmd::Reset) => {
                                saw_reset = true;
                                pending_req = None;
                            }
                            Ok(PrefetchCmd::Shutdown) => shutdown = true,
                            Err(_) => break,
                        }
                    }
                    if shutdown {
                        break;
                    }
                    if saw_reset {
                        if let Some(s) = streamer.as_mut() {
                            s.kill_and_close();
                        }
                    }
                    let Some(req) = pending_req else { continue };
                    let dms = delay_worker.load(Ordering::Relaxed);
                    if dms > 0 {
                        sleep_with_cancel(Duration::from_millis(dms), &req.cancel);
                    }
                    if req.cancel.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let Some((mtime_nanos, file_len, ref expected_sha)) = req.expected_sha256 {
                        let hash_ok = sha256_file(&req.video_path).map(|h| h == *expected_sha).unwrap_or(false);
                        if req.cancel.load(Ordering::SeqCst) {
                            continue;
                        }
                        if !hash_ok {
                            if let Some(s) = streamer.as_mut() { s.kill_and_close(); }
                            let _ = done_tx.send(PrefetchDone::Tampered {
                                gen_id: req.gen_id, req_id: req.req_id, take_id: req.take_id,
                                video_path: req.video_path, mtime_nanos, file_len, expected_sha256: expected_sha.clone(),
                            });
                            continue;
                        }
                    }
                    let dec = match streamer.as_mut() {
                        Some(s) => s,
                        None => match StreamingProxyDecoder::open_default() {
                            Ok(s) => streamer.insert(s.with_active_pid_slot(Arc::clone(&pid_worker))),
                            Err(_) => {
                                let _ = done_tx.send(PrefetchDone::Failed { gen_id: req.gen_id, req_id: req.req_id, take_id: req.take_id });
                                continue;
                            }
                        },
                    };
                    let (pw, ph) = resolve_preview_dimensions_for_video(&req.video_path);
                    let eff_count = if pw > PROXY_WIDTH || ph > PROXY_HEIGHT {
                        req.count.min(HD_PREFETCH_CHUNK_FRAMES).max(1)
                    } else {
                        req.count
                    };
                    match dec.decode_window_cancellable(
                        &req.video_path, req.total_frames, req.in_frame, req.start_frame,
                        eff_count, pw, ph, Some(&req.cancel),
                    ) {
                        Ok(frames) if !req.cancel.load(Ordering::SeqCst) && !frames.is_empty() => {
                            let _ = done_tx.send(PrefetchDone::Decoded {
                                gen_id: req.gen_id, req_id: req.req_id, take_id: req.take_id,
                                video_path: req.video_path, verified_hash: req.expected_sha256,
                                in_frame: req.in_frame, start_frame: req.start_frame, frames,
                            });
                        }
                        _ if !req.cancel.load(Ordering::SeqCst) => {
                            let _ = done_tx.send(PrefetchDone::Failed { gen_id: req.gen_id, req_id: req.req_id, take_id: req.take_id });
                        }
                        _ => {}
                    }
                }
                if let Some(mut s) = streamer.take() { s.kill_and_close(); }
            })
            .ok();

        Self {
            tx: Some(cmd_tx), rx: done_rx, handle, gen_id: 0, req_id: 0,
            active_cancel: None, active_decode_pid, in_flight: None, test_delay_ms,
        }
    }

    pub fn set_test_delay(&self, delay: Duration) {
        self.test_delay_ms.store(delay.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn current_gen_id(&self) -> u64 { self.gen_id }
    pub fn current_req_id(&self) -> u64 { self.req_id }
    pub fn is_busy(&self) -> bool { self.in_flight.is_some() }

    pub fn is_in_flight_for(&self, take_id: &str, video_path: &Path, in_frame: u32, start_frame: u32) -> bool {
        self.in_flight.as_ref().is_some_and(|(_, tid, p, inf, sf)| {
            tid == take_id && p == video_path && *inf == in_frame && *sf == start_frame
        })
    }

    fn cancel_active_decode_child(&self) {
        kill_tracked_process_group(&self.active_decode_pid);
    }

    /// Bump generation and discard stale replies without tearing down an idle reusable stream.
    pub fn bump_generation(&mut self) {
        self.gen_id = self.gen_id.saturating_add(1);
        self.req_id = self.req_id.saturating_add(1);
        if self.in_flight.is_some() {
            if let Some(ref c) = self.active_cancel { c.store(true, Ordering::SeqCst); }
            self.cancel_active_decode_child();
        }
        self.active_cancel = None;
        self.in_flight = None;
        while self.rx.try_recv().is_ok() {}
    }

    /// Cancel any in-flight prefetch, kill any active/parked streaming `ffmpeg` child, and bump generation.
    pub fn reset(&mut self) {
        self.gen_id = self.gen_id.saturating_add(1);
        self.req_id = self.req_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel { c.store(true, Ordering::SeqCst); }
        self.cancel_active_decode_child();
        self.active_cancel = None;
        self.in_flight = None;
        if let Some(ref tx) = self.tx { let _ = tx.send(PrefetchCmd::Reset); }
        while self.rx.try_recv().is_ok() {}
    }

    /// Request background hash verification (optional) + decode of `[start_frame, start_frame + count)`.
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &mut self, take_id: &str, video_path: &Path, expected_sha256: Option<(u64, u64, String)>,
        total_frames: u32, in_frame: u32, start_frame: u32, count: u32,
    ) {
        if count == 0 { return; }
        let mut keep_streaming_in_flight = false;
        if let Some((_, ref tid, ref p, inf, sf)) = self.in_flight {
            if tid == take_id && p == video_path && inf == in_frame {
                if sf == start_frame { return; }
                if start_frame > sf && start_frame - sf <= STREAM_MAX_FORWARD_DRAIN_FRAMES {
                    keep_streaming_in_flight = true;
                }
            }
        }
        let Some(ref tx) = self.tx else { return };
        if self.in_flight.is_some() && !keep_streaming_in_flight {
            if let Some(ref prev_cancel) = self.active_cancel { prev_cancel.store(true, Ordering::SeqCst); }
            self.cancel_active_decode_child();
        }
        self.req_id = self.req_id.saturating_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        self.in_flight = Some((self.req_id, take_id.to_string(), video_path.to_path_buf(), in_frame, start_frame));
        let _ = tx.send(PrefetchCmd::Decode(PrefetchRequest {
            gen_id: self.gen_id, req_id: self.req_id, take_id: take_id.to_string(),
            video_path: video_path.to_path_buf(), expected_sha256, total_frames, in_frame, start_frame, count, cancel,
        }));
    }

    /// Non-blocking poll for completed prefetch windows / tamper verdicts.
    pub fn try_recv(&mut self) -> Vec<PrefetchDone> {
        let mut out = Vec::new();
        while let Ok(done) = self.rx.try_recv() {
            if done.gen_id() == self.gen_id
                && self.in_flight.as_ref().is_some_and(|(rid, ..)| *rid == done.req_id())
            {
                self.in_flight = None;
                self.active_cancel = None;
            }
            out.push(done);
        }
        out
    }
}

impl Drop for ProxyPrefetcher {
    fn drop(&mut self) {
        if let Some(ref c) = self.active_cancel { c.store(true, Ordering::SeqCst); }
        self.cancel_active_decode_child();
        if let Some(tx) = self.tx.take() { let _ = tx.send(PrefetchCmd::Shutdown); }
        if let Some(h) = self.handle.take() { let _ = h.join(); }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgJobKind {
    AnchorExtract,
    ImportCandidate,
    MockRepairCandidate,
    MockShotVideo,
    ExportChapter,
    ExportDraftPreview,
}

pub(crate) struct DetachedMockShotVideo {
    pub shot_id: String,
    pub shot_title: String,
    pub tier: QualityTier,
    pub is_promote: bool,
    pub take: Take,
}

pub(crate) enum BgJobResult {
    AnchorsLoaded {
        before: Vec<AnchorCandidateFrame>,
        after: Vec<AnchorCandidateFrame>,
    },
    CandidateBuilt {
        detached: DetachedSpliceResult,
    },
    MockShotVideoBuilt {
        result: DetachedMockShotVideo,
    },
    ExportDone {
        report: V4ExportReport,
        is_draft: bool,
    },
    Cancelled {
        label_ko: String,
    },
    Failed {
        label_ko: String,
        error: String,
    },
}

pub(crate) struct ActiveBgJob {
    pub kind: BgJobKind,
    pub label_ko: String,
    pub cancel: Arc<AtomicBool>,
    pub rx: Receiver<BgJobResult>,
    pub handle: Option<JoinHandle<()>>,
}

impl ActiveBgJob {
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn finish_join(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ActiveBgJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_anchor_extract_job(
    video_path: PathBuf,
    fps: u32,
    in_frame: u32,
    defect_start: u32,
    defect_end: u32,
    total_frames: u32,
) -> ActiveBgJob {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let label = "클린 앵커 후보 추출".to_string();
    let label_w = label.clone();

    let handle = thread::Builder::new()
        .name("vcue-bg-anchors".to_string())
        .spawn(move || {
            if cancel_w.load(Ordering::SeqCst) {
                let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                return;
            }
            let ffmpeg = match find_ffmpeg_bin() {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: format!("ffmpeg 실행 파일을 찾을 수 없습니다: {e}"),
                    });
                    return;
                }
            };
            match extract_anchor_candidates_with_in_frame(
                &ffmpeg,
                &video_path,
                fps,
                in_frame,
                defect_start,
                defect_end,
                total_frames,
                240,
                135,
            ) {
                Ok((before, after)) => {
                    if cancel_w.load(Ordering::SeqCst) {
                        let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                    } else {
                        let _ = tx.send(BgJobResult::AnchorsLoaded { before, after });
                    }
                }
                Err(SpliceError::Cancelled) => {
                    let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                }
                Err(e) => {
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: format!("{e}"),
                    });
                }
            }
        })
        .ok();

    ActiveBgJob {
        kind: BgJobKind::AnchorExtract,
        label_ko: label,
        cancel,
        rx,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_import_candidate_job(
    workspace_dir: PathBuf,
    project_snapshot: ProjectV4,
    shot_id: String,
    base_take_id: String,
    repair_id: String,
    candidate_take_id: String,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    instruction: String,
    bridge_rel_or_abs: String,
    engine: String,
) -> ActiveBgJob {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let label = "수리 후보 접합".to_string();
    let label_w = label.clone();

    let handle = thread::Builder::new()
        .name("vcue-bg-splice".to_string())
        .spawn(move || {
            match run_repair_splice_detached(
                &workspace_dir,
                &project_snapshot,
                &shot_id,
                &base_take_id,
                &repair_id,
                defect,
                before_frame,
                after,
                &instruction,
                &bridge_rel_or_abs,
                &engine,
                &candidate_take_id,
                true,
                Some(&cancel_w),
            ) {
                Ok(detached) => {
                    let _ = tx.send(BgJobResult::CandidateBuilt { detached });
                }
                Err(e) if cancel_w.load(Ordering::SeqCst) || e.contains("cancelled") => {
                    let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                }
                Err(e) => {
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: e,
                    });
                }
            }
        })
        .ok();

    ActiveBgJob {
        kind: BgJobKind::ImportCandidate,
        label_ko: label,
        cancel,
        rx,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_mock_repair_candidate_job(
    workspace_dir: PathBuf,
    project_snapshot: ProjectV4,
    shot_id: String,
    base_take_id: String,
    repair_id: String,
    candidate_take_id: String,
    base_video: PathBuf,
    defect: [u32; 2],
    before_frame: u32,
    after: RepairAfter,
    after_opt: Option<u32>,
    span_len: u32,
    overlap: u32,
    seed: u64,
    tier: QualityTier,
    instruction: String,
) -> ActiveBgJob {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let label = "모의 수리 후보 생성 및 접합".to_string();
    let label_w = label.clone();

    let handle = thread::Builder::new()
        .name("vcue-bg-mock-repair".to_string())
        .spawn(move || {
            if cancel_w.load(Ordering::SeqCst) {
                let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                return;
            }
            let style = match tier {
                QualityTier::Draft => SynthTierStyle::Draft,
                QualityTier::Standard => SynthTierStyle::Standard,
                QualityTier::Highlight => SynthTierStyle::Highlight,
            };
            let work_dir = workspace_dir
                .join("work")
                .join(format!("mock_bridge_{}_{}", shot_id, seed % 100_000));
            let _ = fs::create_dir_all(&work_dir);
            let bridge_mp4 = work_dir.join("bridge.mp4");

            if let Err(e) = synthesize_repair_bridge_mp4(
                &base_video,
                before_frame,
                after_opt,
                span_len,
                overlap,
                seed,
                style,
                &bridge_mp4,
            ) {
                let _ = fs::remove_dir_all(&work_dir);
                let _ = tx.send(BgJobResult::Failed {
                    label_ko: label_w,
                    error: format!("모의 브리지 생성 실패: {e}"),
                });
                return;
            }
            if cancel_w.load(Ordering::SeqCst) {
                let _ = fs::remove_dir_all(&work_dir);
                let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                return;
            }

            let rel_bridge = bridge_mp4
                .strip_prefix(&workspace_dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| bridge_mp4.to_string_lossy().into_owned());

            let res = run_repair_splice_detached(
                &workspace_dir,
                &project_snapshot,
                &shot_id,
                &base_take_id,
                &repair_id,
                defect,
                before_frame,
                after,
                &instruction,
                &rel_bridge,
                "default",
                &candidate_take_id,
                true,
                Some(&cancel_w),
            );
            let _ = fs::remove_dir_all(&work_dir);
            match res {
                Ok(detached) => {
                    let _ = tx.send(BgJobResult::CandidateBuilt { detached });
                }
                Err(e) if cancel_w.load(Ordering::SeqCst) || e.contains("cancelled") => {
                    let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                }
                Err(e) => {
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: e,
                    });
                }
            }
        })
        .ok();

    ActiveBgJob {
        kind: BgJobKind::MockRepairCandidate,
        label_ko: label,
        cancel,
        rx,
        handle,
    }
}

pub(crate) fn spawn_export_job(
    workspace_dir: PathBuf,
    project: ProjectV4,
    out_filename: String,
    is_draft: bool,
) -> ActiveBgJob {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let label = if is_draft {
        "초안 시사용 MP4 내보내기".to_string()
    } else {
        "최종본 MP4 내보내기".to_string()
    };
    let label_w = label.clone();

    let handle = thread::Builder::new()
        .name("vcue-bg-export".to_string())
        .spawn(move || {
            let out_mp4 = workspace_dir.join("exports").join(&out_filename);
            let mode = if is_draft {
                ExportMode::DraftPreview
            } else {
                ExportMode::FinalMaster
            };
            match export_v4_chapter_with_mode(
                &workspace_dir,
                &project,
                &out_mp4,
                mode,
                Some(&cancel_w),
            ) {
                Ok(report) => {
                    let _ = tx.send(BgJobResult::ExportDone { report, is_draft });
                }
                Err(e) if cancel_w.load(Ordering::SeqCst) || e.contains("cancelled") => {
                    let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                }
                Err(e) => {
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: e,
                    });
                }
            }
        })
        .ok();

    ActiveBgJob {
        kind: if is_draft {
            BgJobKind::ExportDraftPreview
        } else {
            BgJobKind::ExportChapter
        },
        label_ko: label,
        cancel,
        rx,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_mock_shot_video_job(
    workspace_dir: PathBuf,
    shot_id: String,
    shot_title: String,
    shot_direction: String,
    tier: QualityTier,
    is_promote: bool,
    take_id: String,
    rel_path: String,
    fps: u32,
    frames: u32,
    seed: u64,
    inputs: Vec<FileRef>,
    first_frame_sha256: Option<String>,
) -> ActiveBgJob {
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_w = cancel.clone();
    let (tx, rx) = mpsc::channel();
    let label = if is_promote {
        format!("(목업) 상위 등급 승격: {shot_title}")
    } else {
        format!("(목업) 샷 영상 생성: {shot_title}")
    };
    let label_w = label.clone();

    let handle = thread::Builder::new()
        .name("vcue-bg-mock-video".to_string())
        .spawn(move || {
            if cancel_w.load(Ordering::SeqCst) {
                let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                return;
            }
            let abs = workspace_dir.join(&rel_path);
            let (sw, sh) = match tier {
                QualityTier::Draft => (320, 180),
                QualityTier::Standard => (480, 270),
                QualityTier::Highlight => (PROXY_WIDTH, PROXY_HEIGHT),
            };
            let style = match tier {
                QualityTier::Draft => SynthTierStyle::Draft,
                QualityTier::Standard => SynthTierStyle::Standard,
                QualityTier::Highlight => SynthTierStyle::Highlight,
            };
            let spec = SynthVisualSpec::new(
                sw,
                sh,
                fps,
                frames,
                seed,
                style,
                format!("{shot_id} [{}]", tier.as_str()),
            );
            if let Err(e) = synthesize_shot_mp4(&abs, &spec) {
                let _ = fs::remove_file(&abs);
                let _ = tx.send(BgJobResult::Failed {
                    label_ko: label_w,
                    error: format!("{e}"),
                });
                return;
            }
            if cancel_w.load(Ordering::SeqCst) {
                let _ = fs::remove_file(&abs);
                let _ = tx.send(BgJobResult::Cancelled { label_ko: label_w });
                return;
            }
            let video_ref = match FileRef::from_file(&abs, rel_path) {
                Ok(r) => r,
                Err(e) => {
                    let _ = fs::remove_file(&abs);
                    let _ = tx.send(BgJobResult::Failed {
                        label_ko: label_w,
                        error: format!("{e}"),
                    });
                    return;
                }
            };
            let take = Take {
                id: take_id,
                shot_id: shot_id.clone(),
                origin: TakeOrigin::Generated,
                quality_tier: Some(tier),
                video: video_ref,
                in_frame: 0,
                frame_count: frames,
                parent_take_id: None,
                repair_id: None,
                recipe: Some(Recipe {
                    engine: format!("mock_synthetic_{}", tier.as_str()),
                    workflow_sha: format!("vcue_mock_v1_{}", tier.as_str()),
                    prompt: shot_direction,
                    seed,
                    inputs,
                    role_inputs: Vec::new(),
                }),
                first_frame_sha256,
            };
            let _ = tx.send(BgJobResult::MockShotVideoBuilt {
                result: DetachedMockShotVideo {
                    shot_id,
                    shot_title,
                    tier,
                    is_promote,
                    take,
                },
            });
        })
        .ok();

    ActiveBgJob {
        kind: BgJobKind::MockShotVideo,
        label_ko: label,
        cancel,
        rx,
        handle,
    }
}
