//! Non-blocking background workers for `vcue-gui`:
//! 1. `ProxyPrefetcher`: single dedicated worker thread decoding upcoming 672x384 proxy
//!    windows via `ProxyDecoder::open_with_in_frame` + `decode_window_cancellable` so
//!    `tick_playback()` never blocks on `ffmpeg`.
//! 2. `ActiveBgJob`: cancellable background worker for heavy jobs (anchor extraction,
//!    candidate splicing, mock repair bridge synthesis, and chapter MP4 export) with real
//!    `Arc<AtomicBool>` `ffmpeg` child-process killing.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use vcue_core::{
    export_v4_chapter_with_mode, run_repair_splice_detached, DetachedSpliceResult, ExportMode,
    V4ExportReport,
};
use vcue_model::{FileRef, ProjectV4, QualityTier, Recipe, RepairAfter, Take, TakeOrigin};
use vcue_splice::{
    extract_anchor_candidates_with_in_frame, find_ffmpeg_bin, synthesize_repair_bridge_mp4,
    synthesize_shot_mp4, AnchorCandidateFrame, ProxyDecoder, ProxyFrame, SpliceError,
    SynthTierStyle, SynthVisualSpec, PROXY_HEIGHT, PROXY_WIDTH,
};

pub const PREFETCH_CHUNK_FRAMES: u32 = 8;
pub const PROXY_RING_CAPACITY_FRAMES: usize = 16;
pub const PROXY_RING_MAX_BYTES: usize = 12 * 1024 * 1024;
pub const SEAM_LOOP_RING_CAPACITY_FRAMES: usize = 52;
pub const SEAM_LOOP_RING_MAX_BYTES: usize = 42 * 1024 * 1024;

struct PrefetchRequest {
    gen_id: u64,
    video_path: PathBuf,
    total_frames: u32,
    in_frame: u32,
    start_frame: u32,
    count: u32,
    cancel: Arc<AtomicBool>,
}

enum PrefetchCmd {
    Decode(PrefetchRequest),
    Shutdown,
}

pub(crate) struct PrefetchDone {
    pub gen_id: u64,
    pub video_path: PathBuf,
    pub in_frame: u32,
    pub start_frame: u32,
    pub frames: Vec<ProxyFrame>,
}

/// Dedicated single-thread proxy window prefetcher with instant generation cancellation.
pub(crate) struct ProxyPrefetcher {
    tx: Option<Sender<PrefetchCmd>>,
    rx: Receiver<PrefetchDone>,
    handle: Option<JoinHandle<()>>,
    gen_id: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    in_flight: Option<(PathBuf, u32, u32)>,
}

impl ProxyPrefetcher {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<PrefetchCmd>();
        let (done_tx, done_rx) = mpsc::channel::<PrefetchDone>();

        let handle = thread::Builder::new()
            .name("vcue-proxy-prefetch".to_string())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    let PrefetchCmd::Decode(mut req) = cmd else {
                        break;
                    };
                    // Coalesce queued requests: keep only the latest non-shutdown request.
                    let mut shutdown = false;
                    while let Ok(next_cmd) = cmd_rx.try_recv() {
                        match next_cmd {
                            PrefetchCmd::Decode(newer) => req = newer,
                            PrefetchCmd::Shutdown => {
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
                    let Ok(decoder) = ProxyDecoder::open_with_in_frame(
                        &req.video_path,
                        req.total_frames,
                        req.in_frame,
                    ) else {
                        continue;
                    };
                    let decoder = decoder.with_dimensions(PROXY_WIDTH, PROXY_HEIGHT);
                    match decoder.decode_window_cancellable(
                        req.start_frame,
                        req.count,
                        Some(&req.cancel),
                    ) {
                        Ok(frames) if !req.cancel.load(Ordering::SeqCst) && !frames.is_empty() => {
                            let _ = done_tx.send(PrefetchDone {
                                gen_id: req.gen_id,
                                video_path: req.video_path,
                                in_frame: req.in_frame,
                                start_frame: req.start_frame,
                                frames,
                            });
                        }
                        _ => {}
                    }
                }
            })
            .ok();

        Self {
            tx: Some(cmd_tx),
            rx: done_rx,
            handle,
            gen_id: 0,
            active_cancel: None,
            in_flight: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Cancel any in-flight prefetch and bump generation (e.g., on shot/take change or scrub).
    pub fn reset(&mut self) {
        self.gen_id = self.gen_id.saturating_add(1);
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.active_cancel = None;
        self.in_flight = None;
        while self.rx.try_recv().is_ok() {}
    }

    /// Request background decode of `[start_frame, start_frame + count)` if not already in flight.
    pub fn request(
        &mut self,
        video_path: &Path,
        total_frames: u32,
        in_frame: u32,
        start_frame: u32,
        count: u32,
    ) {
        if count == 0 {
            return;
        }
        if let Some((ref p, inf, sf)) = self.in_flight {
            if p == video_path && inf == in_frame && sf == start_frame {
                return;
            }
        }
        let Some(ref tx) = self.tx else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        self.in_flight = Some((video_path.to_path_buf(), in_frame, start_frame));
        let _ = tx.send(PrefetchCmd::Decode(PrefetchRequest {
            gen_id: self.gen_id,
            video_path: video_path.to_path_buf(),
            total_frames,
            in_frame,
            start_frame,
            count,
            cancel,
        }));
    }

    /// Non-blocking poll for completed prefetch windows.
    pub fn try_recv(&mut self) -> Option<PrefetchDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            if done.gen_id == self.gen_id {
                if let Some((ref p, inf, sf)) = self.in_flight {
                    if *p == done.video_path && inf == done.in_frame && sf == done.start_frame {
                        self.in_flight = None;
                    }
                }
                latest = Some(done);
            }
        }
        latest
    }
}

impl Drop for ProxyPrefetcher {
    fn drop(&mut self) {
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(PrefetchCmd::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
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
