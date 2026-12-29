//! Locking, version-context stamping, and pure-std UTC RFC3339 timestamp helpers for
//! `vcue_remarks.json` operations.

use crate::v4_live_gpu_lock::{canonical_ws_key, open_lock_file, OsFileLock};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use vcue_model::{
    current_chapter_music_paths, current_shot_voice_paths, ProjectV4, RemarkAbout, RemarkContext,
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

pub(crate) struct RemarksLockGuard {
    _in_proc_guard: MutexGuard<'static, ()>,
    _os_lock: OsFileLock,
}

impl RemarksLockGuard {
    pub(crate) fn acquire(root: &Path, ui_priority: bool) -> Result<Self, String> {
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
