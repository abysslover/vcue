//! Atomic filesystem agent task folder bridge (`tasks/{open,claimed,done,expired}/`).
//!
//! - Same-filesystem `rename(open -> claimed)` prevents double-claiming under concurrency.
//! - Heartbeat file (`heartbeat.json`) tracks active agent connectivity within 12 minutes.
//! - Stale expiry: 1st timeout returns to `open`; 2nd timeout moves non-user tasks to `expired`
//!   (QA tasks record `"look (no answer)"`, never `"pass"`), while `fix_request` stays in `open`.
//! - Answer validator enforces schema, registered `vcue` commands, and rejects human approval
//!   gate bypasses (`finish_approve`, `publish_approve`).

use crate::store::{load_json_exact, save_json_atomic_0600};
use crate::time::{epoch_secs_to_rfc3339, now_epoch_secs, parse_rfc3339_epoch_secs};
use crate::{JobError, JobResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use vcue_model::contains_middle_dot;

pub const SCHEMA_TASK: &str = "vcue.task/v1";
pub const SCHEMA_HEARTBEAT: &str = "vcue.agent_heartbeat/v1";
pub const SCHEMA_TASK_OUTCOME: &str = "vcue.task_outcome/v1";
pub const SCHEMA_COMMANDS: &str = "vcue.commands/v1";
pub const SCHEMA_REVIEW_ANSWER: &str = "vcue.review_answer/v1";

pub const AGENT_CONNECTED_WINDOW_SECS: i64 = 12 * 60;

const REGISTERED_COMMANDS: &[&str] = &[
    "status",
    "assets",
    "timeline",
    "audio",
    "block",
    "splice",
    "job",
    "check",
    "doctor",
    "commands",
    "job.list",
    "job.collect",
    "audio.gate",
    "audio.duck",
    "block.route",
    "block.check",
    "splice.plan",
    "splice.repair",
    "check.run",
    "check.review",
    "check.accept",
    "cut.set",
    "block.set",
];

const APPROVAL_BYPASS_TOKENS: &[&str] = &[
    "finish_approve",
    "publish_approve",
    "approve_finish",
    "approve_publish",
    "finish.approve",
    "publish.approve",
    "shot.finish",
    "publish.package",
];

const FORBIDDEN_BYPASS_KEYS: &[&str] = &[
    "finish_approve",
    "publish_approve",
    "bypass_approval",
    "skip_approval",
    "auto_approve",
    "force_approve",
    "human_approved",
];

static CLAIM_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    pub schema: String,
    pub id: String,
    pub kind: String,
    pub tier: String,
    pub asked_ko: String,
    #[serde(default)]
    pub segment_id: Option<String>,
    #[serde(default)]
    pub read: Vec<String>,
    pub answer_schema: String,
    pub limit_min: u32,
    #[serde(default)]
    pub tries: u32,
    #[serde(default)]
    pub claimed_by: Option<String>,
    #[serde(default)]
    pub deadline_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentHeartbeat {
    pub schema: String,
    pub agent_id: String,
    pub last_seen_at: String,
    pub last_seen_epoch_secs: i64,
    pub wait_min: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpiredTaskOutcome {
    pub schema: String,
    pub task_id: String,
    pub verdict: String,
    pub display: String,
    pub expired_at: String,
    pub tries: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpireReport {
    pub returned_to_open: Vec<String>,
    pub moved_to_expired: Vec<String>,
    pub user_fix_kept_open: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConnectionStatus {
    pub connected: bool,
    pub open_count: usize,
    pub claimed_count: usize,
    pub done_count: usize,
    pub expired_count: usize,
}

#[derive(Debug, Clone)]
pub struct NextOptions {
    pub agent_id: String,
    pub wait_duration: Duration,
    pub poll_interval: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NextOutcome {
    Claimed { task: TaskRecord },
    NoTask { open_count: usize, expired_count: usize },
}

#[derive(Debug, Clone)]
pub struct TaskQueue {
    root: PathBuf,
}

impl TaskQueue {
    pub fn new(workspace_dir: impl AsRef<Path>) -> Self {
        Self {
            root: workspace_dir.as_ref().join("tasks"),
        }
    }

    pub fn open_dir(&self) -> PathBuf {
        self.root.join("open")
    }

    pub fn claimed_dir(&self) -> PathBuf {
        self.root.join("claimed")
    }

    pub fn done_dir(&self) -> PathBuf {
        self.root.join("done")
    }

    pub fn expired_dir(&self) -> PathBuf {
        self.root.join("expired")
    }

    pub fn heartbeat_path(&self) -> PathBuf {
        self.root.join("heartbeat.json")
    }

    pub fn ensure_dirs(&self) -> JobResult<()> {
        for d in [
            self.open_dir(),
            self.claimed_dir(),
            self.done_dir(),
            self.expired_dir(),
        ] {
            fs::create_dir_all(&d).map_err(|source| JobError::Io {
                path: d.display().to_string(),
                source,
            })?;
        }
        Ok(())
    }

    pub fn enqueue(&self, mut task: TaskRecord) -> JobResult<PathBuf> {
        self.ensure_dirs()?;
        if task.schema != SCHEMA_TASK {
            return Err(JobError::Task(format!(
                "invalid task schema '{}', expected '{}'",
                task.schema, SCHEMA_TASK
            )));
        }
        if task.id.trim().is_empty() || task.id.contains('/') || task.id.starts_with('.') {
            return Err(JobError::Task(format!("invalid task id '{}'", task.id)));
        }
        if task.limit_min == 0 {
            task.limit_min = 15;
        }
        task.claimed_by = None;
        task.deadline_at = None;
        let path = self.open_dir().join(format!("{}.json", task.id));
        save_json_atomic_0600(&path, &task)?;
        Ok(path)
    }

    pub fn write_heartbeat(
        &self,
        agent_id: &str,
        wait_min: u32,
        now_secs: i64,
    ) -> JobResult<AgentHeartbeat> {
        self.ensure_dirs()?;
        let hb = AgentHeartbeat {
            schema: SCHEMA_HEARTBEAT.to_string(),
            agent_id: agent_id.to_string(),
            last_seen_at: epoch_secs_to_rfc3339(now_secs),
            last_seen_epoch_secs: now_secs,
            wait_min,
        };
        save_json_atomic_0600(&self.heartbeat_path(), &hb)?;
        Ok(hb)
    }

    pub fn connection_status_at(&self, now_secs: i64) -> JobResult<AgentConnectionStatus> {
        let connected = if self.heartbeat_path().exists() {
            let hb: AgentHeartbeat = load_json_exact(&self.heartbeat_path())?;
            let age = now_secs.saturating_sub(hb.last_seen_epoch_secs);
            (0..=AGENT_CONNECTED_WINDOW_SECS).contains(&age)
        } else {
            false
        };
        Ok(AgentConnectionStatus {
            connected,
            open_count: list_ids(&self.open_dir())?.len(),
            claimed_count: list_ids(&self.claimed_dir())?.len(),
            done_count: list_ids(&self.done_dir())?.len(),
            expired_count: list_ids(&self.expired_dir())?.len(),
        })
    }

    pub fn next(&self, opts: &NextOptions) -> JobResult<NextOutcome> {
        self.ensure_dirs()?;
        let started = Instant::now();
        let wait_min = (opts.wait_duration.as_secs() / 60) as u32;
        let mut last_hb: Option<Instant> = None;

        loop {
            let now = now_epoch_secs();
            if last_hb.map(|t| t.elapsed() >= Duration::from_secs(30)).unwrap_or(true) {
                self.write_heartbeat(&opts.agent_id, wait_min, now)?;
                last_hb = Some(Instant::now());
            }
            let _ = self.expire_stale_at(now)?;
            if let Some(task) = self.claim_one_at(&opts.agent_id, now)? {
                return Ok(NextOutcome::Claimed { task });
            }
            if opts.wait_duration.is_zero() || started.elapsed() >= opts.wait_duration {
                return Ok(NextOutcome::NoTask {
                    open_count: list_ids(&self.open_dir())?.len(),
                    expired_count: list_ids(&self.expired_dir())?.len(),
                });
            }
            let rem = opts.wait_duration.saturating_sub(started.elapsed());
            std::thread::sleep(opts.poll_interval.min(rem));
        }
    }

    /// Atomic claim via same-filesystem `rename(open -> claimed)`.
    pub fn claim_one_at(&self, agent_id: &str, now_secs: i64) -> JobResult<Option<TaskRecord>> {
        self.ensure_dirs()?;
        for id in list_ids(&self.open_dir())? {
            let open_path = self.open_dir().join(format!("{id}.json"));
            let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
            let staging = self
                .claimed_dir()
                .join(format!(".{id}.claiming.{}.{seq}.json", std::process::id()));
            match fs::rename(&open_path, &staging) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(JobError::Io {
                        path: open_path.display().to_string(),
                        source,
                    });
                }
            }
            let mut task: TaskRecord = load_json_exact(&staging)?;
            task.claimed_by = Some(agent_id.to_string());
            let dl = now_secs.saturating_add((task.limit_min.max(1) as i64) * 60);
            task.deadline_at = Some(epoch_secs_to_rfc3339(dl));
            let claimed_path = self.claimed_dir().join(format!("{id}.json"));
            save_json_atomic_0600(&claimed_path, &task)?;
            let _ = fs::remove_file(&staging);
            return Ok(Some(task));
        }
        Ok(None)
    }

    pub fn expire_stale_at(&self, now_secs: i64) -> JobResult<ExpireReport> {
        self.ensure_dirs()?;
        let mut report = ExpireReport::default();
        for id in list_ids(&self.claimed_dir())? {
            let claimed_path = self.claimed_dir().join(format!("{id}.json"));
            let task: TaskRecord = match load_json_exact(&claimed_path) {
                Ok(t) => t,
                Err(JobError::Io { ref source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            let Some(dl_secs) = task.deadline_at.as_deref().and_then(parse_rfc3339_epoch_secs)
            else {
                continue;
            };
            if now_secs < dl_secs {
                continue;
            }
            let seq = CLAIM_SEQ.fetch_add(1, Ordering::Relaxed);
            let staging = self
                .claimed_dir()
                .join(format!(".{id}.expiring.{}.{seq}.json", std::process::id()));
            match fs::rename(&claimed_path, &staging) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(JobError::Io {
                        path: claimed_path.display().to_string(),
                        source,
                    });
                }
            }
            let mut updated: TaskRecord = load_json_exact(&staging)?;
            updated.tries = updated.tries.saturating_add(1);
            updated.claimed_by = None;
            updated.deadline_at = None;

            if updated.tries == 1 {
                save_json_atomic_0600(&self.open_dir().join(format!("{id}.json")), &updated)?;
                let _ = fs::remove_file(&staging);
                report.returned_to_open.push(id);
            } else if updated.kind.eq_ignore_ascii_case("fix_request") {
                save_json_atomic_0600(&self.open_dir().join(format!("{id}.json")), &updated)?;
                let _ = fs::remove_file(&staging);
                report.user_fix_kept_open.push(id);
            } else {
                save_json_atomic_0600(&self.expired_dir().join(format!("{id}.json")), &updated)?;
                let _ = fs::remove_file(&staging);
                if is_qa_kind(&updated.kind) {
                    let outcome = ExpiredTaskOutcome {
                        schema: SCHEMA_TASK_OUTCOME.to_string(),
                        task_id: id.clone(),
                        verdict: "look".to_string(),
                        display: "look (no answer)".to_string(),
                        expired_at: epoch_secs_to_rfc3339(now_secs),
                        tries: updated.tries,
                    };
                    save_json_atomic_0600(
                        &self.expired_dir().join(format!("{id}.outcome.json")),
                        &outcome,
                    )?;
                }
                report.moved_to_expired.push(id);
            }
        }
        Ok(report)
    }

    pub fn answer_json(&self, task_id: &str, answer: &Value) -> JobResult<PathBuf> {
        self.ensure_dirs()?;
        let claimed_path = self.claimed_dir().join(format!("{task_id}.json"));
        if !claimed_path.exists() {
            return Err(JobError::Task(format!("task '{task_id}' is not claimed")));
        }
        let task: TaskRecord = load_json_exact(&claimed_path)?;
        validate_task_answer(&task, answer)?;

        let ans_path = self.done_dir().join(format!("{task_id}.answer.json"));
        let done_path = self.done_dir().join(format!("{task_id}.json"));
        save_json_atomic_0600(&ans_path, answer)?;
        save_json_atomic_0600(&done_path, &task)?;
        let _ = fs::remove_file(&claimed_path);
        Ok(ans_path)
    }

    pub fn load_expired_outcome(&self, task_id: &str) -> JobResult<Option<ExpiredTaskOutcome>> {
        let p = self.expired_dir().join(format!("{task_id}.outcome.json"));
        if !p.exists() {
            return Ok(None);
        }
        Ok(Some(load_json_exact(&p)?))
    }

    pub fn list_open(&self) -> JobResult<Vec<String>> {
        list_ids(&self.open_dir())
    }

    pub fn list_claimed(&self) -> JobResult<Vec<String>> {
        list_ids(&self.claimed_dir())
    }

    pub fn list_done(&self) -> JobResult<Vec<String>> {
        list_ids(&self.done_dir())
    }

    pub fn list_expired(&self) -> JobResult<Vec<String>> {
        list_ids(&self.expired_dir())
    }
}

pub fn validate_task_answer(task: &TaskRecord, answer: &Value) -> JobResult<()> {
    if contains_middle_dot(&serde_json::to_string(answer)?) {
        return Err(JobError::Task(
            "answer contains forbidden middle dot U+00B7".to_string(),
        ));
    }
    let obj = answer
        .as_object()
        .ok_or_else(|| JobError::Task("answer root must be a JSON object".to_string()))?;
    let schema = obj
        .get("schema")
        .and_then(|v| v.as_str())
        .ok_or_else(|| JobError::Task("missing required 'schema' field".to_string()))?;
    if schema != task.answer_schema {
        return Err(JobError::Task(format!(
            "schema mismatch: expected '{}', got '{}'",
            task.answer_schema, schema
        )));
    }
    scan_approval_bypass(answer, "$")?;

    if task.answer_schema == SCHEMA_COMMANDS {
        let cmds = obj
            .get("commands")
            .and_then(|v| v.as_array())
            .filter(|a| !a.is_empty())
            .ok_or_else(|| JobError::Task("'commands' must be a non-empty array".to_string()))?;
        for (i, item) in cmds.iter().enumerate() {
            let map = item
                .as_object()
                .ok_or_else(|| JobError::Task(format!("commands[{i}] must be an object")))?;
            let raw_id = map
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| JobError::Task(format!("commands[{i}].id required")))?;
            if !map.get("args").map(|v| v.is_object()).unwrap_or(false) {
                return Err(JobError::Task(format!("commands[{i}].args must be an object")));
            }
            let norm = normalize_cmd(raw_id);
            if is_bypass_token(&norm) {
                return Err(JobError::ApprovalBypassRejected(format!(
                    "commands[{i}] attempted human approval bypass '{raw_id}'"
                )));
            }
            if !REGISTERED_COMMANDS.iter().any(|&c| c == norm) {
                return Err(JobError::Task(format!(
                    "commands[{i}] uses unregistered command '{raw_id}'"
                )));
            }
        }
    }
    Ok(())
}

fn normalize_cmd(raw: &str) -> String {
    raw.trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(".")
        .to_ascii_lowercase()
}

fn is_bypass_token(norm: &str) -> bool {
    APPROVAL_BYPASS_TOKENS
        .iter()
        .any(|&t| norm == t || norm.contains("finish_approve") || norm.contains("publish_approve"))
}

fn scan_approval_bypass(val: &Value, path: &str) -> JobResult<()> {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let kn = normalize_cmd(k);
                if FORBIDDEN_BYPASS_KEYS.iter().any(|&fk| fk == kn) {
                    let on = match v {
                        Value::Bool(b) => *b,
                        Value::Null => false,
                        _ => true,
                    };
                    if on {
                        return Err(JobError::ApprovalBypassRejected(format!(
                            "forbidden bypass field '{path}.{k}'"
                        )));
                    }
                }
                scan_approval_bypass(v, &format!("{path}.{k}"))?;
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                scan_approval_bypass(item, &format!("{path}[{i}]"))?;
            }
        }
        Value::String(s) => {
            if is_bypass_token(&normalize_cmd(s)) {
                return Err(JobError::ApprovalBypassRejected(format!(
                    "forbidden approval gate token '{s}' at '{path}'"
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_qa_kind(kind: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    k == "qa" || k.starts_with("qa_") || k.starts_with("review") || k == "check_review"
}

fn list_ids(dir: &Path) -> JobResult<Vec<String>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for entry in fs::read_dir(dir).map_err(|source| JobError::Io {
        path: dir.display().to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| JobError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if p.is_file()
            && !name.starts_with('.')
            && name.ends_with(".json")
            && !name.ends_with(".answer.json")
            && !name.ends_with(".outcome.json")
        {
            ids.push(name.trim_end_matches(".json").to_string());
        }
    }
    ids.sort();
    Ok(ids)
}
