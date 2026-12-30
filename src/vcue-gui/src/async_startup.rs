//! Non-blocking background workers for `vcue-gui` startup (`WorkspaceLoadWorker`) and
//! full-chapter audio waveform summary (`WaveformWorker`), plus `StartupWorkers` bundle.
//!
//! Every worker uses a monotonic `req_id` generation counter so cancelling, quitting, or
//! opening another file/folder cleanly supersedes any stale in-flight disk operation.

pub(crate) use crate::async_md_picker::{
    compute_zenity_flag, ExternalPickerOutcome, ExternalPickerTarget, ExternalPickerWorker,
    MarkdownImportWorker, MdImportOutcome,
};
use crate::state_types::{ClusterJobView, DiskFileStamp, LineAudioPreview};
use crate::v4_demo::{empty_cluster, empty_project};
use crate::workspace::{
    build_line_audio_cache, estimate_workspace_media_bytes, load_or_init_model_catalog,
    load_real_jobs, run_bgm_prefilter_cache_bounded, run_line_prefilter_cache,
    scan_candidate_videos, LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, UNIX_EPOCH};
use vcue_audio::AudioPrefilterReport;
use vcue_core::{
    compute_chapter_waveform_summary, get_remarks_lico_session, load_remarks,
    load_v4_workspace_recovering_history_with_sha, normalize_lico_session_name,
    reconcile_stale_sending_remarks, ChapterWaveformSummary,
};
use vcue_job::ModelCatalog;
use vcue_model::{
    audit_project_tiers_with_history, load_json, sha256_bytes, ChangeImpactReport,
    ChapterTierSummary, ComputeClusterConfig, ProjectHistoryV4, ProjectV4, RemarkEntry,
    PROJECT_V4_FILENAME,
};

/// Bundle of startup/import/waveform/picker background workers owned by `AsyncUiState`.
pub(crate) struct StartupWorkers {
    pub workspace_load: WorkspaceLoadWorker,
    pub waveform: WaveformWorker,
    pub md_import: MarkdownImportWorker,
    pub ext_picker: ExternalPickerWorker,
}

impl StartupWorkers {
    pub fn new() -> Self {
        Self {
            workspace_load: WorkspaceLoadWorker::new(),
            waveform: WaveformWorker::new(),
            md_import: MarkdownImportWorker::new(),
            ext_picker: ExternalPickerWorker::new(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.workspace_load.is_busy()
            || self.waveform.is_busy()
            || self.md_import.is_busy()
            || self.ext_picker.is_busy()
    }

    pub fn cancel_all(&self) {
        self.workspace_load.cancel();
        self.waveform.cancel();
        self.md_import.cancel();
        self.ext_picker.cancel();
    }
}

// ---------------------------------------------------------------------------
// 1. WorkspaceLoadWorker
// ---------------------------------------------------------------------------

pub(crate) struct WorkspaceLoadDone {
    pub req_id: u64,
    pub dir: PathBuf,
    pub project: ProjectV4,
    pub history: ProjectHistoryV4,
    pub project_loaded: bool,
    pub missing_project: bool,
    pub load_errors: Vec<String>,
    pub interrupted_notice: Option<String>,
    pub cluster: ComputeClusterConfig,
    pub model_catalog: ModelCatalog,
    pub tier_summary: ChapterTierSummary,
    pub jobs: Vec<ClusterJobView>,
    pub candidate_files: Vec<PathBuf>,
    pub large_ws: bool,
    pub change_impact: ChangeImpactReport,
    pub line_audio_cache: BTreeMap<String, LineAudioPreview>,
    pub prefilter_cache: BTreeMap<String, AudioPrefilterReport>,
    pub bgm_prefilter_cache: BTreeMap<String, AudioPrefilterReport>,
    pub remarks_items: Vec<RemarkEntry>,
    pub remarks_lico_session: Option<String>,
    pub project_disk_stamp: Option<DiskFileStamp>,
    pub project_disk_sha: Option<String>,
    pub remarks_disk_stamp: Option<DiskFileStamp>,
}

struct WorkspaceLoadSlot {
    pending: Option<(u64, PathBuf)>,
    shutdown: bool,
    test_delay: Duration,
    test_post_read_delay: Duration,
}

pub(crate) struct WorkspaceLoadWorker {
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    shared: Arc<(Mutex<WorkspaceLoadSlot>, Condvar)>,
    rx: Receiver<WorkspaceLoadDone>,
    handle: Option<JoinHandle<()>>,
}

impl WorkspaceLoadWorker {
    pub fn new() -> Self {
        let next_id = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let shared = Arc::new((
            Mutex::new(WorkspaceLoadSlot {
                pending: None,
                shutdown: false,
                test_delay: Duration::ZERO,
                test_post_read_delay: Duration::ZERO,
            }),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel();
        let sh = Arc::clone(&shared);
        let nid = Arc::clone(&next_id);
        let bz = Arc::clone(&busy);
        let handle = thread::Builder::new()
            .name("vcue-ws-load".to_string())
            .spawn(move || workspace_load_loop(sh, nid, bz, tx))
            .ok();
        Self {
            next_id,
            busy,
            shared,
            rx,
            handle,
        }
    }

    pub fn request(&self, dir: PathBuf) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.shared.0.lock() {
            g.pending = Some((id, dir));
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

    pub fn set_post_read_delay(&self, delay: Duration) {
        if let Ok(mut g) = self.shared.0.lock() {
            g.test_post_read_delay = delay;
        }
    }

    pub fn try_recv_latest(&self) -> Option<WorkspaceLoadDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            latest = Some(done);
        }
        latest
    }
}

impl Drop for WorkspaceLoadWorker {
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

fn workspace_load_loop(
    shared: Arc<(Mutex<WorkspaceLoadSlot>, Condvar)>,
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WorkspaceLoadDone>,
) {
    loop {
        let (req_id, dir, delay, post_delay) = {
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
            let Some((id, d)) = g.pending.take() else {
                continue;
            };
            (id, d, g.test_delay, g.test_post_read_delay)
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

        let done = load_workspace_payload(req_id, dir, post_delay);
        if next_id.load(Ordering::SeqCst) == req_id {
            let _ = tx.send(done);
            busy.store(false, Ordering::SeqCst);
        }
    }
}

fn load_workspace_payload(req_id: u64, dir: PathBuf, post_read_delay: Duration) -> WorkspaceLoadDone {
    let project_path = dir.join(PROJECT_V4_FILENAME);
    // Capture disk stamp BEFORE reading `vcue_project.json` and hash the EXACT bytes parsed
    // so an external writer updating the file right after our read is always detected!
    let project_disk_stamp = file_stamp_worker(&project_path);
    let exists = project_disk_stamp.is_some() || project_path.exists();
    let mut load_errors = Vec::new();
    let mut interrupted_notice = None;
    let (project, history, project_loaded, missing_project, project_disk_sha) = if !exists {
        (empty_project(), ProjectHistoryV4::new(), false, true, None)
    } else {
        match load_v4_workspace_recovering_history_with_sha(&dir) {
            Ok((p, mut h, hist_warn, sha)) => {
                if let Some(w) = hist_warn {
                    load_errors.push(w);
                }
                if let Some(note) = h.interrupted_job_note.take() {
                    interrupted_notice = Some(note);
                }
                (p, h, true, false, Some(sha))
            }
            Err(e) => {
                load_errors.push(format!("Failed to load {PROJECT_V4_FILENAME}: {e}"));
                (empty_project(), ProjectHistoryV4::new(), false, false, None)
            }
        }
    };
    if !post_read_delay.is_zero() {
        thread::sleep(post_read_delay);
    }

    let cluster = load_json::<ComputeClusterConfig>(dir.join("vcue_cluster.json"))
        .unwrap_or_else(|_| empty_cluster());
    let model_catalog = load_or_init_model_catalog(&dir);
    let tier_summary = audit_project_tiers_with_history(&project, Some(&history));
    let jobs = load_real_jobs(&dir);
    let candidate_files = scan_candidate_videos(&dir);
    let large_ws = project_loaded
        && estimate_workspace_media_bytes(&dir, &project) > LARGE_WORKSPACE_MEDIA_THRESHOLD_BYTES;
    let (line_audio_cache, prefilter_cache, bgm_prefilter_cache) =
        if project_loaded && !large_ws {
            (
                build_line_audio_cache(&dir, &project),
                run_line_prefilter_cache(&dir, &project),
                run_bgm_prefilter_cache_bounded(&dir, &project, 8 * 1024 * 1024),
            )
        } else {
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new())
        };
    let change_impact = project.compute_change_impact();

    let remarks_path = dir.join(vcue_model::REMARKS_V1_FILENAME);
    let remarks_disk_stamp = file_stamp_worker(&remarks_path);
    let (remarks_items, remarks_lico_session) = if project_loaded {
        let _ = reconcile_stale_sending_remarks(&dir);
        if let Ok(store) = load_remarks(&dir) {
            let sess = store
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)
                .or_else(|| get_remarks_lico_session(&dir).ok().flatten());
            (store.remarks, sess)
        } else {
            (Vec::new(), None)
        }
    } else {
        (Vec::new(), None)
    };

    WorkspaceLoadDone {
        req_id,
        dir,
        project,
        history,
        project_loaded,
        missing_project,
        load_errors,
        interrupted_notice,
        cluster,
        model_catalog,
        tier_summary,
        jobs,
        candidate_files,
        large_ws,
        change_impact,
        line_audio_cache,
        prefilter_cache,
        bgm_prefilter_cache,
        remarks_items,
        remarks_lico_session,
        project_disk_stamp,
        project_disk_sha,
        remarks_disk_stamp,
    }
}

fn file_stamp_worker(path: &Path) -> Option<DiskFileStamp> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0u64;
    Some((mtime, meta.len(), ino))
}

// ---------------------------------------------------------------------------
// 2. WaveformWorker (off-UI 114-WAV chapter waveform summary)
// ---------------------------------------------------------------------------

pub(crate) struct WaveformDone {
    pub req_id: u64,
    pub workspace_dir: PathBuf,
    pub mutation_gen: u64,
    pub waveform: ChapterWaveformSummary,
}

struct WaveformRequest {
    req_id: u64,
    mutation_gen: u64,
    workspace_dir: PathBuf,
    project: ProjectV4,
    buckets: usize,
}

struct WaveformSlot {
    pending: Option<WaveformRequest>,
    shutdown: bool,
    test_delay: Duration,
}

pub(crate) struct WaveformWorker {
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    shared: Arc<(Mutex<WaveformSlot>, Condvar)>,
    rx: Receiver<WaveformDone>,
    handle: Option<JoinHandle<()>>,
}

impl WaveformWorker {
    pub fn new() -> Self {
        let next_id = Arc::new(AtomicU64::new(0));
        let busy = Arc::new(AtomicBool::new(false));
        let shared = Arc::new((
            Mutex::new(WaveformSlot {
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
            .name("vcue-waveform".to_string())
            .spawn(move || waveform_loop(sh, nid, bz, tx))
            .ok();
        Self {
            next_id,
            busy,
            shared,
            rx,
            handle,
        }
    }

    pub fn request(
        &self,
        workspace_dir: PathBuf,
        project: ProjectV4,
        mutation_gen: u64,
        buckets: usize,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.shared.0.lock() {
            g.pending = Some(WaveformRequest {
                req_id: id,
                mutation_gen,
                workspace_dir,
                project,
                buckets,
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

    pub fn try_recv_latest(&self) -> Option<WaveformDone> {
        let mut latest = None;
        while let Ok(done) = self.rx.try_recv() {
            latest = Some(done);
        }
        latest
    }
}

impl Drop for WaveformWorker {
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

fn waveform_loop(
    shared: Arc<(Mutex<WaveformSlot>, Condvar)>,
    next_id: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    tx: Sender<WaveformDone>,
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

        if !delay.is_zero() {
            let steps = ((delay.as_millis() as u64) / 10).max(1);
            for _ in 0..steps {
                if next_id.load(Ordering::SeqCst) != req.req_id {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        if next_id.load(Ordering::SeqCst) != req.req_id {
            continue;
        }
        let wf = compute_or_load_cached_waveform(&req.workspace_dir, &req.project, req.buckets);
        if next_id.load(Ordering::SeqCst) == req.req_id {
            let _ = tx.send(WaveformDone {
                req_id: req.req_id,
                workspace_dir: req.workspace_dir,
                mutation_gen: req.mutation_gen,
                waveform: wf,
            });
            busy.store(false, Ordering::SeqCst);
        }
    }
}

const WAVEFORM_CACHE_SCHEMA: &str = "vcue.waveform_cache/v2";

fn wav_file_stat_token(workspace_dir: &Path, rel: &str) -> String {
    let p = crate::workspace::resolve_workspace_path(workspace_dir, rel);
    match fs::metadata(&p) {
        Ok(m) => {
            let (secs, nanos) = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), d.subsec_nanos()))
                .unwrap_or((0, 0));
            format!("{rel}:{}:{secs}:{nanos};", m.len())
        }
        Err(_) => format!("{rel}:missing;"),
    }
}

fn compute_waveform_cache_fingerprint(
    workspace_dir: &Path,
    project: &ProjectV4,
    buckets: usize,
) -> String {
    let mut acc = format!(
        "v1|b={buckets}|fps={}|sel_bgm={:?}|",
        project.chapter.fps, project.chapter.selected_bgm_candidate_id
    );
    for sid in &project.chapter.shot_ids {
        if let Some(sh) = project.shot(sid) {
            acc.push_str(&format!(
                "s:{}:{}:{:?}:{:?}|",
                sh.id, sh.duration_frames, sh.act_label, sh.part_label
            ));
            for lr in &sh.lines {
                acc.push_str(&format!("lr:{}:{}|", lr.line_id, lr.offset_frames));
            }
        }
    }
    for line in &project.lines {
        acc.push_str(&format!(
            "l:{}:{}:{}:{}:{}|",
            line.id, line.speaker, line.voice_id, line.subtitle_only, line.text
        ));
        if !line.subtitle_only {
            if let Some(ref fref) = line.audio {
                acc.push_str(&wav_file_stat_token(workspace_dir, &fref.path));
            }
        }
    }
    for sc in &project.chapter.script {
        acc.push_str(&format!("sc:{:?}:{}:{}|", sc.shot_id, sc.speaker, sc.say));
    }
    if let Ok(bgm_json) = serde_json::to_string(&(
        &project.chapter.bgm_regions,
        &project.chapter.bgm_dips,
        &project.chapter.bgm_mix,
    )) {
        acc.push_str(&bgm_json);
    }
    for reg in &project.chapter.bgm_regions {
        acc.push_str(&wav_file_stat_token(workspace_dir, &reg.audio.path));
    }
    for cand in &project.chapter.bgm_candidates {
        acc.push_str(&format!("c:{}:{}|", cand.id, cand.label));
        acc.push_str(&wav_file_stat_token(workspace_dir, &cand.audio.path));
    }
    sha256_bytes(acc.as_bytes())
}

/// Load a previously cached chapter waveform summary if every referenced WAV file's
/// `(path, size, mtime)` and project audio layout match; otherwise compute and persist cache.
pub(crate) fn compute_or_load_cached_waveform(
    workspace_dir: &Path,
    project: &ProjectV4,
    buckets: usize,
) -> ChapterWaveformSummary {
    let cache_dir = workspace_dir.join("work").join("preview_audio");
    let cache_path = cache_dir.join("vcue_waveform_cache.json");
    let fp = compute_waveform_cache_fingerprint(workspace_dir, project, buckets);

    if let Ok(raw) = fs::read_to_string(&cache_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            let schema_ok = val.get("schema").and_then(|v| v.as_str()) == Some(WAVEFORM_CACHE_SCHEMA);
            let fp_ok = val.get("fingerprint").and_then(|v| v.as_str()) == Some(fp.as_str());
            let buckets_ok = val.get("buckets").and_then(|v| v.as_u64()) == Some(buckets as u64);
            if schema_ok && fp_ok && buckets_ok {
                if let Some(sum_val) = val.get("summary") {
                    if let Ok(summary) =
                        serde_json::from_value::<ChapterWaveformSummary>(sum_val.clone())
                    {
                        return summary;
                    }
                }
            }
        }
    }

    let summary = compute_chapter_waveform_summary(workspace_dir, project, buckets);
    if fs::create_dir_all(&cache_dir).is_ok() {
        let payload = serde_json::json!({
            "schema": WAVEFORM_CACHE_SCHEMA,
            "fingerprint": fp,
            "buckets": buckets,
            "summary": &summary,
        });
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let tmp = cache_dir.join(format!(".vcue_waveform_cache.tmp.{}", std::process::id()));
            if fs::write(&tmp, &bytes).is_ok() {
                if fs::rename(&tmp, &cache_path).is_err() {
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
    }
    summary
}
