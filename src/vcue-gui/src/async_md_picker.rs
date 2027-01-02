//! Non-blocking background workers for Markdown (`.md`) plan import/creation and external
//! OS file dialogs (`zenity` / `kdialog`), split from `async_startup.rs` to stay well under
//! the 800-line file guardrail.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use vcue_core::{
    create_project_from_markdown_plan_no_fsync, parse_markdown_chapter_plan, PlanImportSummary,
};
use vcue_gui_primitives::controls::FilePickerKind;
use vcue_model::{ProjectHistoryV4, ProjectV4};

// ---------------------------------------------------------------------------
// 1. MarkdownImportWorker (non-blocking .md read/parse/create)
// ---------------------------------------------------------------------------

pub(crate) enum MdImportRequest {
    CreateNew {
        req_id: u64,
        plan_path: PathBuf,
        out_dir: PathBuf,
    },
    ReadAndParseIntoExisting {
        req_id: u64,
        plan_path: PathBuf,
        fps: u32,
    },
}

pub(crate) enum MdImportOutcome {
    CreatedNew {
        req_id: u64,
        plan_path: PathBuf,
        new_dir: PathBuf,
        project: ProjectV4,
        history: ProjectHistoryV4,
        summary: PlanImportSummary,
        sync_paths: Vec<PathBuf>,
    },
    ParsedForExisting {
        req_id: u64,
        plan_path: PathBuf,
        raw_md: String,
    },
    Failed {
        req_id: u64,
        error: String,
    },
}

impl MdImportOutcome {
    pub fn req_id(&self) -> u64 {
        match self {
            Self::CreatedNew { req_id, .. }
            | Self::ParsedForExisting { req_id, .. }
            | Self::Failed { req_id, .. } => *req_id,
        }
    }
}

struct MdImportSlot {
    pending: Option<MdImportRequest>,
    shutdown: bool,
    test_delay: Duration,
}

pub(crate) struct MarkdownImportWorker {
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    shared: Arc<(Mutex<MdImportSlot>, Condvar)>,
    rx: Receiver<MdImportOutcome>,
    handle: Option<JoinHandle<()>>,
}

impl MarkdownImportWorker {
    pub fn new() -> Self {
        let next_id = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let shared = Arc::new((
            Mutex::new(MdImportSlot {
                pending: None,
                shutdown: false,
                test_delay: Duration::ZERO,
            }),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel();
        let sh = Arc::clone(&shared);
        let nid = Arc::clone(&next_id);
        let bz = Arc::clone(&busy);
        let handle = thread::Builder::new()
            .name("vcue-md-import".to_string())
            .spawn(move || md_import_loop(sh, nid, bz, tx))
            .ok();
        Self {
            next_id,
            busy,
            shared,
            rx,
            handle,
        }
    }

    pub fn request_create_new(&self, plan_path: PathBuf, out_dir: PathBuf) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.shared.0.lock() {
            g.pending = Some(MdImportRequest::CreateNew {
                req_id: id,
                plan_path,
                out_dir,
            });
            self.shared.1.notify_one();
        }
        id
    }

    pub fn request_parse_for_existing(&self, plan_path: PathBuf, fps: u32) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.shared.0.lock() {
            g.pending = Some(MdImportRequest::ReadAndParseIntoExisting {
                req_id: id,
                plan_path,
                fps,
            });
            self.shared.1.notify_one();
        }
        id
    }

    pub fn cancel(&self) {
        self.next_id.fetch_add(1, Ordering::SeqCst);
        self.busy.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.shared.0.lock() {
            g.pending = None;
        }
    }

    pub fn current_req_id(&self) -> u64 {
        self.next_id.load(Ordering::SeqCst)
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn set_test_delay(&self, delay: Duration) {
        if let Ok(mut g) = self.shared.0.lock() {
            g.test_delay = delay;
        }
    }

    pub fn try_recv_latest(&self) -> Option<MdImportOutcome> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            latest = Some(done);
        }
        latest
    }
}

impl Drop for MarkdownImportWorker {
    fn drop(&mut self) {
        self.cancel();
        if let Ok(mut g) = self.shared.0.lock() {
            g.shutdown = true;
            g.pending = None;
            self.shared.1.notify_all();
        }
        let _ = self.handle.take();
    }
}

fn md_import_loop(
    shared: Arc<(Mutex<MdImportSlot>, Condvar)>,
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<MdImportOutcome>,
) {
    loop {
        let (req, delay) = {
            let Ok(mut g) = shared.0.lock() else { return };
            while g.pending.is_none() && !g.shutdown {
                g = match shared.1.wait(g) {
                    Ok(v) => v,
                    Err(_) => return,
                };
            }
            if g.shutdown {
                return;
            }
            let Some(r) = g.pending.take() else {
                continue;
            };
            (r, g.test_delay)
        };

        let req_id = match &req {
            MdImportRequest::CreateNew { req_id, .. }
            | MdImportRequest::ReadAndParseIntoExisting { req_id, .. } => *req_id,
        };

        if !delay.is_zero() {
            let steps = ((delay.as_millis() as u64) / 10).max(1);
            for _ in 0..steps {
                if next_id.load(Ordering::SeqCst) != req_id {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        if next_id.load(Ordering::SeqCst) != req_id {
            continue;
        }

        let outcome = match req {
            MdImportRequest::CreateNew {
                req_id,
                plan_path,
                out_dir,
            } => match create_project_from_markdown_plan_no_fsync(&plan_path, &out_dir) {
                Ok((project, history, summary, sync_paths)) => MdImportOutcome::CreatedNew {
                    req_id,
                    plan_path,
                    new_dir: out_dir,
                    project,
                    history,
                    summary,
                    sync_paths,
                },
                Err(e) => MdImportOutcome::Failed { req_id, error: e },
            },
            MdImportRequest::ReadAndParseIntoExisting {
                req_id,
                plan_path,
                fps,
            } => match fs::read_to_string(&plan_path) {
                Ok(raw_md) => match parse_markdown_chapter_plan(&raw_md, fps) {
                    Ok(_) => MdImportOutcome::ParsedForExisting {
                        req_id,
                        plan_path,
                        raw_md,
                    },
                    Err(e) => MdImportOutcome::Failed { req_id, error: e },
                },
                Err(e) => MdImportOutcome::Failed {
                    req_id,
                    error: format!("Failed to read {}: {e}", plan_path.display()),
                },
            },
        };

        if next_id.load(Ordering::SeqCst) == req_id {
            let _ = tx.send(outcome);
            busy.store(false, Ordering::SeqCst);
        }
    }
}

// ---------------------------------------------------------------------------
// 2. ExternalPickerWorker (non-blocking zenity/kdialog with target & child kill)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExternalPickerTarget {
    pub workspace_dir: PathBuf,
    pub shot_id: Option<String>,
    pub line_id: Option<String>,
}

pub(crate) enum ExternalPickerOutcome {
    Selected {
        req_id: u64,
        kind: FilePickerKind,
        path: PathBuf,
        target: ExternalPickerTarget,
    },
    Cancelled {
        req_id: u64,
    },
    Unavailable {
        req_id: u64,
    },
}

impl ExternalPickerOutcome {
    pub fn req_id(&self) -> u64 {
        match self {
            Self::Selected { req_id, .. }
            | Self::Cancelled { req_id }
            | Self::Unavailable { req_id } => *req_id,
        }
    }
}

pub(crate) struct ExternalPickerWorker {
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    active_handle: Mutex<Option<JoinHandle<()>>>,
    tx: Sender<ExternalPickerOutcome>,
    rx: Receiver<ExternalPickerOutcome>,
}

impl ExternalPickerWorker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            next_id: Arc::new(AtomicU64::new(0)),
            busy: Arc::new(AtomicBool::new(false)),
            shutdown: Arc::new(AtomicBool::new(false)),
            active_handle: Mutex::new(None),
            tx,
            rx,
        }
    }

    pub fn launch(
        &self,
        kind: FilePickerKind,
        is_folder: bool,
        start_dir: String,
        zenity_flag: String,
        target: ExternalPickerTarget,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.busy.store(true, Ordering::SeqCst);
        let nid = Arc::clone(&self.next_id);
        let bz = Arc::clone(&self.busy);
        let sd = Arc::clone(&self.shutdown);
        let tx = self.tx.clone();
        let handle = thread::Builder::new()
            .name("vcue-ext-picker".to_string())
            .spawn(move || {
                let outcome = run_external_picker_cmd(
                    id,
                    kind,
                    is_folder,
                    &start_dir,
                    &zenity_flag,
                    target,
                    &nid,
                    &sd,
                );
                if nid.load(Ordering::SeqCst) == id && !sd.load(Ordering::SeqCst) {
                    let _ = tx.send(outcome);
                    bz.store(false, Ordering::SeqCst);
                }
            })
            .ok();
        if let Ok(mut g) = self.active_handle.lock() {
            *g = handle;
        }
        id
    }

    pub fn cancel(&self) {
        self.next_id.fetch_add(1, Ordering::SeqCst);
        self.busy.store(false, Ordering::SeqCst);
    }

    pub fn current_req_id(&self) -> u64 {
        self.next_id.load(Ordering::SeqCst)
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn try_recv_latest(&self) -> Option<ExternalPickerOutcome> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            latest = Some(done);
        }
        latest
    }
}

impl Drop for ExternalPickerWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.cancel();
        if let Ok(mut g) = self.active_handle.lock() {
            if let Some(h) = g.take() {
                let _ = h.join();
            }
        }
    }
}

fn spawn_external_picker_child(
    kind: FilePickerKind,
    is_folder: bool,
    start_dir: &str,
    zenity_flag: &str,
) -> std::io::Result<std::process::Child> {
    if is_folder {
        Command::new("zenity")
            .args([
                "--file-selection",
                "--directory",
                "--title",
                "VCUE Select Folder",
                zenity_flag,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .or_else(|_| {
                Command::new("kdialog")
                    .args(["--getexistingdirectory", start_dir])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            })
    } else {
        let filter_glob = match kind {
            FilePickerKind::Script => "*.txt *.md",
            FilePickerKind::PlanMarkdown => "*.md",
            FilePickerKind::VoiceWav => "*.wav",
            FilePickerKind::VideoMp4
            | FilePickerKind::CandidateMp4
            | FilePickerKind::BlockingClipMp4 => "*.mp4",
            FilePickerKind::KeyframePng => "*.png",
            FilePickerKind::ShotFirstFrame | FilePickerKind::ObjectRefPng => {
                "*.png *.jpg *.jpeg *.webp"
            }
            FilePickerKind::BlockingKeyframe => "*.png *.jpg *.jpeg",
            FilePickerKind::ProjectFolder | FilePickerKind::EpisodeFolder => "*",
        };
        Command::new("zenity")
            .args([
                "--file-selection",
                "--title",
                "VCUE Select File",
                zenity_flag,
                "--file-filter",
                filter_glob,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .or_else(|_| {
                Command::new("kdialog")
                    .args(["--getopenfilename", start_dir, filter_glob])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_external_picker_cmd(
    req_id: u64,
    kind: FilePickerKind,
    is_folder: bool,
    start_dir: &str,
    zenity_flag: &str,
    target: ExternalPickerTarget,
    next_id: &AtomicU64,
    shutdown: &AtomicBool,
) -> ExternalPickerOutcome {
    let Ok(mut child) = spawn_external_picker_child(kind, is_folder, start_dir, zenity_flag) else {
        return ExternalPickerOutcome::Unavailable { req_id };
    };
    let mut stdout_pipe = child.stdout.take();
    loop {
        if next_id.load(Ordering::SeqCst) != req_id || shutdown.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return ExternalPickerOutcome::Cancelled { req_id };
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return ExternalPickerOutcome::Cancelled { req_id };
                }
                let mut raw_bytes = Vec::new();
                if let Some(ref mut pipe) = stdout_pipe {
                    let _ = pipe.read_to_end(&mut raw_bytes);
                }
                let raw = String::from_utf8_lossy(&raw_bytes).trim().to_string();
                if raw.is_empty() {
                    return ExternalPickerOutcome::Cancelled { req_id };
                }
                return ExternalPickerOutcome::Selected {
                    req_id,
                    kind,
                    path: PathBuf::from(&raw),
                    target,
                };
            }
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return ExternalPickerOutcome::Cancelled { req_id };
            }
        }
    }
}

pub(crate) fn compute_zenity_flag(
    kind: FilePickerKind,
    start_dir: &str,
    last_plan_path: Option<&str>,
) -> String {
    if kind == FilePickerKind::PlanMarkdown {
        if let Some(lp) = last_plan_path.filter(|p| Path::new(p).is_file()) {
            return format!("--filename={lp}");
        }
    }
    if start_dir.ends_with('/') {
        format!("--filename={start_dir}")
    } else {
        format!("--filename={start_dir}/")
    }
}
