//! `vcue-job` (Layer 1): multi-node compute-env GPU dispatcher, crash-safe UUIDv5 atomic job
//! queue, pure-std HTTP/1.1 ComfyUI client, and atomic agent task folder bridge.

pub mod cluster;
pub mod crypto;
pub mod http;
pub mod media;
pub mod model_dispatch;
pub mod models;
pub mod queue;
pub mod store;
pub mod task;
pub mod time;

pub use cluster::{ClusterDispatcher, ResolvedEndpoint, WorkloadKind};
pub use model_dispatch::{
    plan_production_phase, prepare_gpu_job_ticket, BatchProductionPlan, ComfyUiPayloadBuilder,
    ComfyUiPayloadRequest, GpuJobTicket, GpuTicketMode, LocalFileDropResolver, PlannedStageJob,
    ProductionPhase, ResolvedDropFile,
};
pub use models::{
    ModelBackendKind, ModelCatalog, ModelProfile, ModelStage, MODELS_V1_FILENAME, SCHEMA_MODELS_V1,
};
pub use queue::{
    is_forbidden_local_comfyui_url, list_jobs, CollectReport, CrashHook, CrashPoint,
    JobListSummary, JobManager, JobRequest, NoopCrashHook, SubmitReport, DEFAULT_MAX_TRIES,
};
pub use store::{
    JobHistoryEntry, JobOutput, JobRecord, JobSpec, JobState, JobStore, JobWant, TakeRecord,
    SCHEMA_JOB, SCHEMA_JOB_SPEC, SCHEMA_TAKE,
};
pub use task::{
    validate_task_answer, AgentConnectionStatus, AgentHeartbeat, ExpireReport, ExpiredTaskOutcome,
    NextOptions, NextOutcome, TaskQueue, TaskRecord, AGENT_CONNECTED_WINDOW_SECS, SCHEMA_COMMANDS,
    SCHEMA_HEARTBEAT, SCHEMA_REVIEW_ANSWER, SCHEMA_TASK, SCHEMA_TASK_OUTCOME,
};

use vcue_model::ModelError;

#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("Server/GPU refused: {0}")]
    ServerRefused(String),
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("Output verification failed: {0}")]
    OutputVerification(String),
    #[error("Task error: {0}")]
    Task(String),
    #[error("Human approval bypass rejected: {0}")]
    ApprovalBypassRejected(String),
    #[error("IO error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Model error: {0}")]
    Model(#[from] ModelError),
    #[error("Injected crash at {0:?}")]
    InjectedCrash(CrashPoint),
}

pub type JobResult<T> = Result<T, JobError>;
