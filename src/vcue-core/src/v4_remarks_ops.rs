//! V8/V10/V16 Remarks core operations (`vcue_remarks.json`).
//!
//! All mutations serialize under a dedicated cross-process + in-process lock
//! (`work/.vcue_remarks.lock`), reloading the latest `vcue_remarks.json` inside the critical
//! section and saving atomically so concurrent GUI bursts, Web Studio requests, background
//! Lico delivery threads, and CLI `--reply` calls never lose remarks.

use crate::v4_lico_bridge::workspace_lico_request_id;
use crate::v4_live_gpu_lock::{canonical_ws_key, open_lock_file, OsFileLock};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_model::{
    current_chapter_music_paths, current_shot_voice_paths, ProjectV4, RemarkAbout, RemarkContext,
    RemarkEntry, RemarkStatus, RemarksStore, PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};

const REMARKS_LOCK_REL: &str = "work/.vcue_remarks.lock";
const REMARKS_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
static UI_REMARKS_WAITERS: AtomicUsize = AtomicUsize::new(0);

fn remarks_mutex_map() -> &'static Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>> {
    static MAP: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

struct UiWaiterBump;
impl Drop for UiWaiterBump {
    fn drop(&mut self) {
        UI_REMARKS_WAITERS.fetch_sub(1, Ordering::AcqRel);
    }
}

struct RemarksLockGuard {
    _in_proc_guard: MutexGuard<'static, ()>,
    _os_lock: OsFileLock,
}

impl RemarksLockGuard {
    fn acquire(root: &Path, ui_priority: bool) -> Result<Self, String> {
        let deadline = Instant::now() + REMARKS_LOCK_TIMEOUT;
        let _ui_bump = if ui_priority {
            UI_REMARKS_WAITERS.fetch_add(1, Ordering::AcqRel);
            Some(UiWaiterBump)
        } else {
            let yield_until = Instant::now() + Duration::from_millis(80);
            while UI_REMARKS_WAITERS.load(Ordering::Acquire) > 0 && Instant::now() < yield_until {
                thread::sleep(Duration::from_millis(4));
            }
            None
        };

        let key = canonical_ws_key(root);
        let mtx: Arc<Mutex<()>> = {
            let mut map = remarks_mutex_map()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
        };
        // Safety: Arc is kept alive permanently in the global OnceLock BTreeMap.
        let leaked_ref: &'static Mutex<()> = unsafe { &*(Arc::as_ptr(&mtx)) };
        let mut backoff = Duration::from_millis(3);
        let in_proc_guard = loop {
            match leaked_ref.try_lock() {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(format!(
                            "timed out waiting for remarks lock {}",
                            root.join(REMARKS_LOCK_REL).display()
                        ));
                    }
                    let rem = deadline.saturating_duration_since(now);
                    thread::sleep(backoff.min(rem));
                    backoff = (backoff * 2).min(Duration::from_millis(25));
                }
            }
        };
        let lock_path = root.join(REMARKS_LOCK_REL);
        let file = open_lock_file(&lock_path)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let os_lock = OsFileLock::acquire_with_timeout(file, remaining)
            .map_err(|e| format!("acquire remarks lock {}: {e}", lock_path.display()))?;
        Ok(Self {
            _in_proc_guard: in_proc_guard,
            _os_lock: os_lock,
        })
    }
}

fn with_remarks_store_mut<T, F>(
    workspace_dir: &Path,
    ui_priority: bool,
    f: F,
) -> Result<T, String>
where
    F: FnOnce(&mut RemarksStore) -> Result<(bool, T), String>,
{
    let _lock = RemarksLockGuard::acquire(workspace_dir, ui_priority)?;
    let mut store = load_remarks(workspace_dir)?;
    let (changed, value) = f(&mut store)?;
    if changed {
        let path = workspace_dir.join(REMARKS_V1_FILENAME);
        store
            .save_atomic(&path)
            .map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
    }
    Ok(value)
}

/// Pure-std UTC RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`) using Howard Hinnant's civil-from-days.
pub fn utc_now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_rfc3339(secs)
}

pub fn format_unix_secs_rfc3339(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Load `vcue_remarks.json` from `workspace_dir`, returning an empty store if missing.
pub fn load_remarks(workspace_dir: &Path) -> Result<RemarksStore, String> {
    let path = workspace_dir.join(REMARKS_V1_FILENAME);
    if !path.exists() {
        return Ok(RemarksStore::new());
    }
    RemarksStore::load(&path).map_err(|e| format!("failed to load {REMARKS_V1_FILENAME}: {e}"))
}

/// Stamp current media version metadata (`take_id`, `video_path`, `audio_paths`, and any
/// `referenced_takes` video paths) onto `ctx` from `project` for V16 version-scoped remarks.
pub fn populate_remark_context_version(
    project: &ProjectV4,
    ctx: &mut RemarkContext,
    about: RemarkAbout,
) {
    if let Some(ref mut refs) = ctx.referenced_takes {
        for r in refs.iter_mut() {
            if let Some(tk) = project.take(&r.take_id) {
                if r.shot_id.is_none() {
                    r.shot_id = Some(tk.shot_id.clone());
                }
                if r.video_path.is_none() {
                    r.video_path = Some(tk.video.path.clone());
                }
            }
        }
        if ctx.take_id.is_none() {
            if let Some(first) = refs.first() {
                ctx.take_id = Some(first.take_id.clone());
                if ctx.video_path.is_none() {
                    ctx.video_path = first.video_path.clone();
                }
            }
        }
    }
    if let Some(ref tid) = ctx.take_id {
        if ctx.video_path.is_none() {
            if let Some(tk) = project.take(tid) {
                ctx.video_path = Some(tk.video.path.clone());
            }
        }
    }
    if let Some(ref sid) = ctx.shot_id {
        if let Some(shot) = project.shot(sid) {
            if ctx.take_id.is_none() {
                if let Some(tid) = shot.selected_take_id.as_deref() {
                    if let Some(tk) = project.take(tid) {
                        ctx.take_id = Some(tk.id.clone());
                        if ctx.video_path.is_none() {
                            ctx.video_path = Some(tk.video.path.clone());
                        }
                    }
                }
            }
            if about == RemarkAbout::Voice && ctx.audio_paths.is_none() {
                ctx.audio_paths = Some(current_shot_voice_paths(project, sid));
            }
        }
    }
    if about == RemarkAbout::Music && ctx.audio_paths.is_none() {
        ctx.audio_paths = Some(current_chapter_music_paths(project));
    }
}

/// Reload latest `vcue_remarks.json` from disk, append a new remark with monotonic `seq` +
/// `rem_{seq:04}`, and save atomically.
pub fn add_remark(
    workspace_dir: &Path,
    text: &str,
    context: RemarkContext,
) -> Result<RemarkEntry, String> {
    add_remark_with_about(workspace_dir, text, context, None, None)
}

/// Append a new remark with explicit `about` target (`video|voice|music`) and optional
/// `parent_remark_id` (used by V16 "Still Here" carry-forward).
pub fn add_remark_with_about(
    workspace_dir: &Path,
    text: &str,
    context: RemarkContext,
    about: Option<RemarkAbout>,
    parent_remark_id: Option<String>,
) -> Result<RemarkEntry, String> {
    add_remark_with_options(
        workspace_dir,
        text,
        context,
        about,
        parent_remark_id,
        None,
        false,
        false,
    )
    .map(|(entry, _)| entry)
}

/// Append a new remark using an optional already-loaded `ProjectV4` (avoiding re-reading
/// `vcue_project.json` on the UI thread) and optionally stamping initial Lico `"sending"`
/// metadata in the exact same locked atomic write so background send threads do not race
/// against rapid remark bursts.
#[allow(clippy::too_many_arguments)]
pub fn add_remark_with_options(
    workspace_dir: &Path,
    text: &str,
    mut context: RemarkContext,
    about: Option<RemarkAbout>,
    parent_remark_id: Option<String>,
    loaded_project: Option<&ProjectV4>,
    stamp_initial_lico_sending: bool,
    ui_priority: bool,
) -> Result<(RemarkEntry, RemarksStore), String> {
    let clean_text = text.trim().replace('\u{00B7}', " ");
    if clean_text.is_empty() {
        return Err("remark text must not be empty".to_string());
    }
    if context.tab.trim().is_empty() {
        context.tab = "general".to_string();
    } else {
        context.tab = context.tab.trim().to_string();
    }
    let eff_about = about.unwrap_or_else(|| {
        if context.bgm_candidate_id.is_some() && context.shot_id.is_none() {
            RemarkAbout::Music
        } else {
            RemarkAbout::Video
        }
    });
    if let Some(project) = loaded_project {
        populate_remark_context_version(project, &mut context, eff_about);
    } else {
        let proj_path = workspace_dir.join(PROJECT_V4_FILENAME);
        if proj_path.is_file() {
            if let Ok(project) = ProjectV4::load(&proj_path) {
                populate_remark_context_version(&project, &mut context, eff_about);
            }
        }
    }

    with_remarks_store_mut(workspace_dir, ui_priority, |store| {
        let max_seq = store.remarks.iter().map(|r| r.seq).max().unwrap_or(0);
        let seq = store.next_seq.max(max_seq.saturating_add(1)).max(1);
        let id = format!("rem_{seq:04}");
        let active_sess = if stamp_initial_lico_sending {
            store
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)
        } else {
            None
        };
        let (lico_session, lico_status, lico_request_id, lico_retry_seq, lico_delivery_uncertain) =
            if let Some(sess) = active_sess {
                let req_id = workspace_lico_request_id(workspace_dir, &id, 0);
                (
                    Some(sess),
                    Some("sending".to_string()),
                    Some(req_id),
                    Some(0),
                    Some(true),
                )
            } else {
                (None, None, None, None, None)
            };
        let entry = RemarkEntry {
            id,
            seq,
            created_at: utc_now_rfc3339(),
            text: clean_text,
            context,
            status: RemarkStatus::Open,
            about: Some(eff_about),
            parent_remark_id,
            reply: None,
            replied_at: None,
            lico_session,
            lico_status,
            lico_error: None,
            lico_request_id,
            lico_retry_seq,
            lico_delivery_uncertain,
            fixed_watch_again: None,
        };
        store.next_seq = seq.saturating_add(1);
        store.remarks.push(entry.clone());
        Ok((true, (entry, store.clone())))
    })
}

enum SinceFilter<'a> {
    SeqGreater(u64),
    TimestampAfter(&'a str),
}

fn parse_since_filter(raw: &str) -> Option<SinceFilter<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return Some(SinceFilter::SeqGreater(n));
    }
    if let Some(rest) = trimmed
        .strip_prefix("rem_")
        .or_else(|| trimmed.strip_prefix("REM_"))
    {
        if let Ok(n) = rest.parse::<u64>() {
            return Some(SinceFilter::SeqGreater(n));
        }
    }
    Some(SinceFilter::TimestampAfter(trimmed))
}

/// List remarks from `workspace_dir`, optionally filtered by `--since <seq|id|ts>` and `--open-only`.
pub fn list_remarks(
    workspace_dir: &Path,
    since: Option<&str>,
    open_only: bool,
) -> Result<Vec<RemarkEntry>, String> {
    let store = load_remarks(workspace_dir)?;
    let filter = since.and_then(parse_since_filter);
    let out = store
        .remarks
        .into_iter()
        .filter(|r| {
            if open_only && r.status != RemarkStatus::Open {
                return false;
            }
            match &filter {
                None => true,
                Some(SinceFilter::SeqGreater(n)) => r.seq > *n,
                Some(SinceFilter::TimestampAfter(ts)) => r.created_at.as_str() > *ts,
            }
        })
        .collect();
    Ok(out)
}

/// Reload latest `vcue_remarks.json` from disk, attach `reply_text` + `status` + `replied_at`
/// to the remark matching `id_or_seq` (e.g. `"rem_0001"` or `"1"`), and save atomically.
pub fn reply_remark(
    workspace_dir: &Path,
    id_or_seq: &str,
    reply_text: &str,
    status: RemarkStatus,
) -> Result<RemarkEntry, String> {
    reply_remark_with_about(workspace_dir, id_or_seq, reply_text, status, None)
}

/// Reply to a remark and optionally reclassify its V16 `about` target (`video|voice|music`).
pub fn reply_remark_with_about(
    workspace_dir: &Path,
    id_or_seq: &str,
    reply_text: &str,
    status: RemarkStatus,
    about: Option<RemarkAbout>,
) -> Result<RemarkEntry, String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let clean_reply = reply_text.trim().replace('\u{00B7}', " ");
    if clean_reply.is_empty() {
        return Err("reply text must not be empty".to_string());
    }

    with_remarks_store_mut(workspace_dir, false, |store| {
        let target_seq = target.parse::<u64>().ok().or_else(|| {
            target
                .strip_prefix("rem_")
                .or_else(|| target.strip_prefix("REM_"))
                .and_then(|s| s.parse::<u64>().ok())
        });

        let entry = store
            .remarks
            .iter_mut()
            .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
            .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;

        entry.reply = Some(clean_reply);
        entry.status = status;
        entry.replied_at = Some(utc_now_rfc3339());
        if entry.lico_session.is_some()
            || matches!(
                entry.lico_status.as_deref(),
                Some(
                    "sending"
                        | "delivered_waiting"
                        | "delivered_interrupted"
                        | "delivery_failed"
                        | "offline_saved"
                )
            )
        {
            entry.lico_status = Some("replied".to_string());
            entry.lico_error = None;
            entry.lico_delivery_uncertain = None;
        }
        if let Some(a) = about {
            entry.about = Some(a);
        }
        if status == RemarkStatus::Done {
            entry.fixed_watch_again = Some(true);
        }
        Ok((true, entry.clone()))
    })
}

/// Mark a remark as resolved (`status = Done`, clearing `fixed_watch_again`) without requiring
/// a reply text (V16 "Resolved" / "해결됨" action on prior-version remarks).
pub fn resolve_remark(workspace_dir: &Path, id_or_seq: &str) -> Result<RemarkEntry, String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    with_remarks_store_mut(workspace_dir, true, |store| {
        let target_seq = target.parse::<u64>().ok().or_else(|| {
            target
                .strip_prefix("rem_")
                .or_else(|| target.strip_prefix("REM_"))
                .and_then(|s| s.parse::<u64>().ok())
        });
        let entry = store
            .remarks
            .iter_mut()
            .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
            .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;
        entry.status = RemarkStatus::Done;
        entry.fixed_watch_again = None;
        if entry.replied_at.is_none() {
            entry.replied_at = Some(utc_now_rfc3339());
        }
        Ok((true, entry.clone()))
    })
}

/// Carry forward a prior-version remark onto the shot's CURRENT media version with one click
/// (V16 "Still Here" / "아직 그대로"), linking `parent_remark_id` back to the prior remark.
pub fn carry_forward_remark(workspace_dir: &Path, id_or_seq: &str) -> Result<RemarkEntry, String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let store = load_remarks(workspace_dir)?;
    let target_seq = target.parse::<u64>().ok().or_else(|| {
        target
            .strip_prefix("rem_")
            .or_else(|| target.strip_prefix("REM_"))
            .and_then(|s| s.parse::<u64>().ok())
    });
    let old = store
        .remarks
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
        .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?
        .clone();

    let mut new_ctx = old.context.clone();
    // Clear old version bindings so `add_remark_with_about` stamps the CURRENT version from disk
    new_ctx.take_id = None;
    new_ctx.video_path = None;
    new_ctx.audio_paths = None;
    new_ctx.referenced_takes = None;

    add_remark_with_about(
        workspace_dir,
        &old.text,
        new_ctx,
        Some(old.effective_about()),
        Some(old.id),
    )
}

/// Normalize a Lico target session name by trimming whitespace, replacing middle-dot glyphs,
/// and stripping any leading `@` mention prefix (e.g. `"@Pri-Director-Critique"` ->
/// `"Pri-Director-Critique"`). Returns `None` if empty after normalization.
pub fn normalize_lico_session_name(raw: &str) -> Option<String> {
    let cleaned = raw.trim().replace('\u{00B7}', " ");
    let stripped = cleaned.trim_start_matches('@').trim();
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// Read the project-level configured Lico session name from `vcue_remarks.json` (default `None`).
pub fn get_remarks_lico_session(root: &Path) -> Result<Option<String>, String> {
    let store = load_remarks(root)?;
    Ok(store
        .lico_session
        .as_deref()
        .and_then(normalize_lico_session_name))
}

/// Set (or clear when `None` / blank) the project-level Lico session name in `vcue_remarks.json`.
pub fn set_remarks_lico_session(
    root: &Path,
    session: Option<&str>,
) -> Result<Option<String>, String> {
    let normalized = session.and_then(normalize_lico_session_name);
    with_remarks_store_mut(root, true, |store| {
        store.lico_session = normalized.clone();
        Ok((true, normalized))
    })
}

/// Atomically prepare an existing remark for a manual Lico retry under `work/.vcue_remarks.lock`.
/// Returns `Ok(None)` if the remark is already `"sending"`, `"delivered_waiting"`,
/// `"delivered_interrupted"`, or already has a `reply` (preventing duplicate delivery).
/// Reuses the same `lico_request_id` when delivery is uncertain, or allocates `_r{seq}` after a
/// confirmed pre-delivery rejection.
pub fn prepare_remark_for_lico_retry(
    root: &Path,
    remark_id: &str,
    session_override: Option<&str>,
) -> Result<Option<(RemarkEntry, String)>, String> {
    let target = remark_id.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    with_remarks_store_mut(root, true, |store| {
        let target_seq = target.parse::<u64>().ok().or_else(|| {
            target
                .strip_prefix("rem_")
                .or_else(|| target.strip_prefix("REM_"))
                .and_then(|s| s.parse::<u64>().ok())
        });
        let configured_sess = session_override
            .and_then(normalize_lico_session_name)
            .or_else(|| {
                store
                    .lico_session
                    .as_deref()
                    .and_then(normalize_lico_session_name)
            });
        let entry = store
            .remarks
            .iter_mut()
            .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
            .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;

        if entry.reply.is_some()
            || matches!(
                entry.lico_status.as_deref(),
                Some("sending" | "delivered_waiting" | "delivered_interrupted" | "replied")
            )
        {
            return Ok((false, None));
        }
        let Some(sess) = configured_sess.or_else(|| {
            entry
                .lico_session
                .as_deref()
                .and_then(normalize_lico_session_name)
        }) else {
            return Err("configure a Lico session before retrying".to_string());
        };
        let (req_id, retry_seq) = if let Some(ref existing) = entry.lico_request_id {
            if entry.lico_delivery_uncertain == Some(true) {
                (existing.clone(), entry.lico_retry_seq.unwrap_or(0))
            } else {
                let next_seq = entry.lico_retry_seq.unwrap_or(0).saturating_add(1);
                (workspace_lico_request_id(root, &entry.id, next_seq), next_seq)
            }
        } else {
            (workspace_lico_request_id(root, &entry.id, 0), 0)
        };
        entry.lico_session = Some(sess.clone());
        entry.lico_status = Some("sending".to_string());
        entry.lico_error = None;
        entry.lico_request_id = Some(req_id);
        entry.lico_retry_seq = Some(retry_seq);
        entry.lico_delivery_uncertain = Some(true);
        Ok((true, Some((entry.clone(), sess))))
    })
}

/// Atomically update a remark's Lico delivery state (`lico_session`, `lico_status`, optional `reply`).
pub fn update_remark_lico_state(
    root: &Path,
    remark_id: &str,
    lico_session: Option<&str>,
    lico_status: &str,
    reply: Option<&str>,
) -> Result<RemarkEntry, String> {
    update_remark_lico_delivery(
        root,
        remark_id,
        lico_session,
        lico_status,
        None,
        None,
        None,
        None,
        reply,
    )
}

/// Atomically update full Lico delivery metadata for a remark (`lico_session`, `lico_status`,
/// concise one-line `lico_error`, workspace-scoped `lico_request_id`, `lico_retry_seq`,
/// `lico_delivery_uncertain`, and optional `reply`).
#[allow(clippy::too_many_arguments)]
pub fn update_remark_lico_delivery(
    root: &Path,
    remark_id: &str,
    lico_session: Option<&str>,
    lico_status: &str,
    lico_error: Option<Option<&str>>,
    lico_request_id: Option<&str>,
    lico_retry_seq: Option<u32>,
    lico_delivery_uncertain: Option<Option<bool>>,
    reply: Option<&str>,
) -> Result<RemarkEntry, String> {
    let target = remark_id.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let clean_status = lico_status.trim().replace('\u{00B7}', " ");
    if clean_status.is_empty() {
        return Err("lico_status must not be empty".to_string());
    }

    with_remarks_store_mut(root, false, |store| {
        let target_seq = target.parse::<u64>().ok().or_else(|| {
            target
                .strip_prefix("rem_")
                .or_else(|| target.strip_prefix("REM_"))
                .and_then(|s| s.parse::<u64>().ok())
        });

        let entry = store
            .remarks
            .iter_mut()
            .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
            .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?;

        // Never let a background send thread clobber a reply already written (e.g. via
        // `vcue remarks --reply` during a long turn) or revert its `lico_status` from `"replied"`.
        if entry.reply.is_some() {
            return Ok((false, entry.clone()));
        }

        if let Some(sess) = lico_session.and_then(normalize_lico_session_name) {
            entry.lico_session = Some(sess);
        }
        entry.lico_status = Some(clean_status.clone());
        if let Some(err_opt) = lico_error {
            entry.lico_error = err_opt
                .map(|e| e.trim().replace('\u{00B7}', " "))
                .filter(|e| !e.is_empty());
        } else if matches!(
            clean_status.as_str(),
            "sending" | "delivered_waiting" | "replied"
        ) {
            entry.lico_error = None;
        }
        if let Some(req_id) = lico_request_id.map(str::trim).filter(|s| !s.is_empty()) {
            entry.lico_request_id = Some(req_id.to_string());
        }
        if let Some(seq) = lico_retry_seq {
            entry.lico_retry_seq = Some(seq);
        }
        if let Some(unc) = lico_delivery_uncertain {
            entry.lico_delivery_uncertain = unc;
        }
        if let Some(raw_reply) = reply {
            let clean_reply = raw_reply.trim().replace('\u{00B7}', " ");
            if !clean_reply.is_empty() {
                entry.reply = Some(clean_reply);
                entry.replied_at = Some(utc_now_rfc3339());
                entry.lico_error = None;
                entry.lico_delivery_uncertain = None;
            }
        }
        Ok((true, entry.clone()))
    })
}

/// Clean up any remarks left stuck in `lico_status == "sending"` from a previous process exit
/// within the 600s send window. Marks them `"delivery_failed"` with `lico_delivery_uncertain = true`
/// so a manual user retry reuses the same `--request-id` without duplicating delivery.
/// Never auto-resends remarks and never creates `vcue_remarks.json` if absent.
pub fn reconcile_stale_sending_remarks(root: &Path) -> Result<usize, String> {
    let path = root.join(REMARKS_V1_FILENAME);
    if !path.is_file() {
        return Ok(0);
    }
    with_remarks_store_mut(root, true, |store| {
        let mut cleaned = 0usize;
        for remark in &mut store.remarks {
            if remark.lico_status.as_deref() == Some("sending") {
                remark.lico_status = Some("delivery_failed".to_string());
                remark.lico_error =
                    Some("interrupted before reply (app closed while sending)".to_string());
                remark.lico_delivery_uncertain = Some(true);
                cleaned += 1;
            }
        }
        Ok((cleaned > 0, cleaned))
    })
}

/// Set `fixed_watch_again = Some(true)` on open/replied remarks matching `shot_id`.
/// Returns the number of remarks updated without creating `vcue_remarks.json` if absent.
pub fn mark_shot_remarks_fixed(root: &Path, shot_id: &str) -> Result<usize, String> {
    let path = root.join(REMARKS_V1_FILENAME);
    if !path.is_file() {
        return Ok(0);
    }
    let target_shot = shot_id.trim();
    if target_shot.is_empty() {
        return Ok(0);
    }

    with_remarks_store_mut(root, false, |store| {
        let mut updated_count = 0usize;
        for remark in &mut store.remarks {
            let shot_matches = remark
                .context
                .shot_id
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case(target_shot))
                .unwrap_or(false);
            let eligible = remark.status != RemarkStatus::WontFix
                && (remark.status == RemarkStatus::Open
                    || remark.reply.is_some()
                    || remark.lico_status.as_deref() == Some("replied"));
            if shot_matches && eligible && remark.fixed_watch_again != Some(true) {
                remark.fixed_watch_again = Some(true);
                updated_count += 1;
            }
        }
        Ok((updated_count > 0, updated_count))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_timestamp_formats_known_rfc3339_dates() {
        assert_eq!(format_unix_secs_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_secs_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_unix_secs_rfc3339(1_735_689_599), "2024-12-31T23:59:59Z");
    }
}
