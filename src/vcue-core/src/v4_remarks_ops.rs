//! V8/V10/V16 Remarks core operations (`vcue_remarks.json`).
//!
//! All mutations serialize under a dedicated cross-process + in-process lock
//! (`work/.vcue_remarks.lock`), reloading the latest `vcue_remarks.json` inside the critical
//! section and saving atomically so concurrent GUI bursts, Web Studio requests, background
//! Lico delivery threads, and CLI `--reply` calls never lose remarks.

use crate::v4_lico_bridge::workspace_lico_request_id;
use crate::v4_remarks_lock::RemarksLockGuard;
pub use crate::v4_remarks_lock::{
    format_unix_secs_rfc3339, populate_remark_context_version, utc_now_rfc3339,
};
use std::path::{Path, PathBuf};
use vcue_model::{
    ProjectV4, RemarkAbout, RemarkContext, RemarkEntry, RemarkStatus, RemarksStore,
    PROJECT_V4_FILENAME, REMARKS_V1_FILENAME,
};

fn with_remarks_store_mut<T, F>(
    workspace_dir: &Path,
    ui_priority: bool,
    f: F,
) -> Result<T, String>
where
    F: FnOnce(&mut RemarksStore) -> Result<(bool, T), String>,
{
    with_remarks_store_mut_with_fsync(workspace_dir, ui_priority, true, f).map(|(v, _)| v)
}

fn with_remarks_store_mut_with_fsync<T, F>(
    workspace_dir: &Path,
    ui_priority: bool,
    fsync_inline: bool,
    f: F,
) -> Result<(T, Vec<PathBuf>), String>
where
    F: FnOnce(&mut RemarksStore) -> Result<(bool, T), String>,
{
    let _lock = RemarksLockGuard::acquire(workspace_dir, ui_priority)?;
    let mut store = load_remarks(workspace_dir)?;
    let (changed, value) = f(&mut store)?;
    let mut sync_paths = Vec::new();
    if changed {
        let path = workspace_dir.join(REMARKS_V1_FILENAME);
        let res = if fsync_inline {
            store.save_atomic(&path)
        } else {
            store.save_atomic_no_fsync(&path)
        };
        res.map_err(|e| format!("failed to save {REMARKS_V1_FILENAME}: {e}"))?;
        if !fsync_inline {
            sync_paths.push(path);
            sync_paths.push(workspace_dir.to_path_buf());
        }
    }
    Ok((value, sync_paths))
}

/// Load `vcue_remarks.json` from `workspace_dir`, returning an empty store if missing.
pub fn load_remarks(workspace_dir: &Path) -> Result<RemarksStore, String> {
    let path = workspace_dir.join(REMARKS_V1_FILENAME);
    if !path.exists() {
        return Ok(RemarksStore::new());
    }
    RemarksStore::load(&path).map_err(|e| format!("failed to load {REMARKS_V1_FILENAME}: {e}"))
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
    context: RemarkContext,
    about: Option<RemarkAbout>,
    parent_remark_id: Option<String>,
    loaded_project: Option<&ProjectV4>,
    stamp_initial_lico_sending: bool,
    ui_priority: bool,
) -> Result<(RemarkEntry, RemarksStore), String> {
    add_remark_with_options_impl(
        workspace_dir,
        text,
        context,
        about,
        parent_remark_id,
        loaded_project,
        stamp_initial_lico_sending,
        ui_priority,
        true,
    )
    .map(|(entry, store, _)| (entry, store))
}

/// Interactive GUI variant of [`add_remark_with_options`] that atomically writes and renames
/// `vcue_remarks.json` without blocking the calling thread on `fsync()`, returning the paths
/// that should be synced by the background durability worker.
#[allow(clippy::too_many_arguments)]
pub fn add_remark_with_options_no_fsync(
    workspace_dir: &Path,
    text: &str,
    context: RemarkContext,
    about: Option<RemarkAbout>,
    parent_remark_id: Option<String>,
    loaded_project: Option<&ProjectV4>,
    stamp_initial_lico_sending: bool,
    ui_priority: bool,
) -> Result<(RemarkEntry, RemarksStore, Vec<PathBuf>), String> {
    add_remark_with_options_impl(
        workspace_dir,
        text,
        context,
        about,
        parent_remark_id,
        loaded_project,
        stamp_initial_lico_sending,
        ui_priority,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn add_remark_with_options_impl(
    workspace_dir: &Path,
    text: &str,
    mut context: RemarkContext,
    about: Option<RemarkAbout>,
    parent_remark_id: Option<String>,
    loaded_project: Option<&ProjectV4>,
    stamp_initial_lico_sending: bool,
    ui_priority: bool,
    fsync_inline: bool,
) -> Result<(RemarkEntry, RemarksStore, Vec<PathBuf>), String> {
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

    let ((entry, store), sync_paths) =
        with_remarks_store_mut_with_fsync(workspace_dir, ui_priority, fsync_inline, |store| {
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
        })?;
    Ok((entry, store, sync_paths))
}

fn parse_remark_target_seq(target: &str) -> Option<u64> {
    target.parse::<u64>().ok().or_else(|| {
        target
            .strip_prefix("rem_")
            .or_else(|| target.strip_prefix("REM_"))
            .and_then(|s| s.parse::<u64>().ok())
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
    let target_seq = parse_remark_target_seq(target);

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
    resolve_remark_impl(workspace_dir, id_or_seq, true).map(|(entry, _)| entry)
}

/// Interactive GUI variant of [`resolve_remark`] returning paths for background `fsync()`.
pub fn resolve_remark_no_fsync(
    workspace_dir: &Path,
    id_or_seq: &str,
) -> Result<(RemarkEntry, Vec<PathBuf>), String> {
    resolve_remark_impl(workspace_dir, id_or_seq, false)
}

fn resolve_remark_impl(
    workspace_dir: &Path,
    id_or_seq: &str,
    fsync_inline: bool,
) -> Result<(RemarkEntry, Vec<PathBuf>), String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    with_remarks_store_mut_with_fsync(workspace_dir, true, fsync_inline, |store| {
    let target_seq = parse_remark_target_seq(target);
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
    carry_forward_remark_impl(workspace_dir, id_or_seq, true).map(|(entry, _)| entry)
}

/// Interactive GUI variant of [`carry_forward_remark`] returning paths for background `fsync()`.
pub fn carry_forward_remark_no_fsync(
    workspace_dir: &Path,
    id_or_seq: &str,
) -> Result<(RemarkEntry, Vec<PathBuf>), String> {
    carry_forward_remark_impl(workspace_dir, id_or_seq, false)
}

fn carry_forward_remark_impl(
    workspace_dir: &Path,
    id_or_seq: &str,
    fsync_inline: bool,
) -> Result<(RemarkEntry, Vec<PathBuf>), String> {
    let target = id_or_seq.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    let store = load_remarks(workspace_dir)?;
    let target_seq = parse_remark_target_seq(target);
    let old = store
        .remarks
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(target) || target_seq == Some(r.seq))
        .ok_or_else(|| format!("remark '{target}' not found in {REMARKS_V1_FILENAME}"))?
        .clone();

    let mut new_ctx = old.context.clone();
    // Clear old version bindings so `add_remark_with_options_impl` stamps the CURRENT version.
    new_ctx.take_id = None;
    new_ctx.video_path = None;
    new_ctx.audio_paths = None;
    new_ctx.referenced_takes = None;

    add_remark_with_options_impl(
        workspace_dir,
        &old.text,
        new_ctx,
        Some(old.effective_about()),
        Some(old.id),
        None,
        false,
        !fsync_inline,
        fsync_inline,
    )
    .map(|(entry, _, sync_paths)| (entry, sync_paths))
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
    set_remarks_lico_session_impl(root, session, true).map(|(saved, _)| saved)
}

/// Interactive GUI variant of [`set_remarks_lico_session`] returning paths for background `fsync()`.
pub fn set_remarks_lico_session_no_fsync(
    root: &Path,
    session: Option<&str>,
) -> Result<(Option<String>, Vec<PathBuf>), String> {
    set_remarks_lico_session_impl(root, session, false)
}

fn set_remarks_lico_session_impl(
    root: &Path,
    session: Option<&str>,
    fsync_inline: bool,
) -> Result<(Option<String>, Vec<PathBuf>), String> {
    let normalized = session.and_then(normalize_lico_session_name);
    with_remarks_store_mut_with_fsync(root, true, fsync_inline, |store| {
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
    prepare_remark_for_lico_retry_impl(root, remark_id, session_override, true).map(|(v, _)| v)
}

/// Interactive GUI variant of [`prepare_remark_for_lico_retry`] returning paths for background `fsync()`.
pub fn prepare_remark_for_lico_retry_no_fsync(
    root: &Path,
    remark_id: &str,
    session_override: Option<&str>,
) -> Result<(Option<(RemarkEntry, String)>, Vec<PathBuf>), String> {
    prepare_remark_for_lico_retry_impl(root, remark_id, session_override, false)
}

fn prepare_remark_for_lico_retry_impl(
    root: &Path,
    remark_id: &str,
    session_override: Option<&str>,
    fsync_inline: bool,
) -> Result<(Option<(RemarkEntry, String)>, Vec<PathBuf>), String> {
    let target = remark_id.trim();
    if target.is_empty() {
        return Err("remark id or seq must not be empty".to_string());
    }
    with_remarks_store_mut_with_fsync(root, true, fsync_inline, |store| {
    let target_seq = parse_remark_target_seq(target);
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
    let target_seq = parse_remark_target_seq(target);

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
    reconcile_stale_sending_remarks_impl(root, true).map(|(n, _)| n)
}

/// Interactive GUI variant of [`reconcile_stale_sending_remarks`] returning paths for background `fsync()`.
pub fn reconcile_stale_sending_remarks_no_fsync(
    root: &Path,
) -> Result<(usize, Vec<PathBuf>), String> {
    reconcile_stale_sending_remarks_impl(root, false)
}

fn reconcile_stale_sending_remarks_impl(
    root: &Path,
    fsync_inline: bool,
) -> Result<(usize, Vec<PathBuf>), String> {
    let path = root.join(REMARKS_V1_FILENAME);
    if !path.is_file() {
        return Ok((0, Vec::new()));
    }
    with_remarks_store_mut_with_fsync(root, true, fsync_inline, |store| {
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

