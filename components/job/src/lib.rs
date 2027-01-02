//! `vcue-job` (Layer 1): multi-node compute-env GPU dispatcher, crash-safe UUIDv5 atomic job
//! queue, pure-std HTTP/1.1 ComfyUI client, and atomic agent task folder bridge.

pub mod catalog_update;
pub mod catalog_update_types;
pub mod cluster;
pub mod cluster_transport;
pub mod comfyui_adapter;
pub mod comfyui_guards;
mod comfyui_http;
pub mod crypto;
pub mod film_graph_builder;
pub mod gpu_batch_scheduler;
pub mod hardware_probe;
pub mod http;
pub mod media;
pub mod model_dispatch;
pub mod models;
pub mod pipeline_binder;
pub mod queue;
pub mod still_image_graph_builder;
pub mod still_providers;
pub mod store;
pub mod task;
pub mod time;
pub mod tts_provider;

pub use catalog_update::{
    apply_catalog_proposal, build_vcue_worker_discovery_spec, list_catalog_proposals,
    load_workspace_catalog_snapshot, read_catalog_history, review_catalog_proposal,
    rollback_catalog, validate_catalog_proposal, workspace_catalog_sha256,
};
pub use catalog_update_types::{
    CatalogApplyReport, CatalogChange, CatalogChangeDiff, CatalogChangeOp, CatalogFieldDiff,
    CatalogHistoryEntry, CatalogProposalSummary, CatalogReviewReport, CatalogRollbackReport,
    CatalogUpdateProposal, CatalogValidationReport, LicoDecisionCard, LicoDecisionOption,
    SourceProvenance, VcueWorkerDiscoverySpec, WorkspaceCatalogSnapshot, HISTORY_LEDGER_FILE,
    HISTORY_REL_DIR, PROPOSALS_REL_DIR, SCHEMA_CATALOG_PROPOSAL, SCHEMA_WORKER_DISCOVERY,
};
pub use cluster::{ClusterDispatcher, ResolvedEndpoint, WorkloadKind};
pub use cluster_transport::{
    acquire_node_gpu_lock, canonical_node_gpu_stem, node_gpu_lock_path,
    resolve_node_gpu_transport, resolve_node_gpu_transport_from_file, try_acquire_node_gpu_lock,
    ResolvedGpuTransport, TransportPlan,
};
pub use comfyui_adapter::{
    LiveCancelOutcome, LiveComfyAdapter, LiveComfyOutput, LiveComfySubmitRequest, LivePollError,
    LivePromptSubmitError, LiveQueueInfo, UploadedComfyFile,
};
pub use comfyui_guards::{
    canonicalize_path_best_effort, is_forbidden_episode_str, resolve_live_gpu_endpoint,
    resolve_live_gpu_endpoint_for_node, validate_approved_live_endpoint,
    validate_approved_live_endpoint_strict, validate_downloaded_media,
    validate_live_gpu_opt_in_ticket, validate_no_forbidden_episode, validate_no_reserved_gpu,
    validate_payload_no_forbidden_episode, ExpectedMediaKind, LiveGpuOptInTicket, LiveGpuTimeouts,
    VerifiedMediaOutput, DEFAULT_LIVE_GPU_MAX_WAIT_SECS, ENV_VCUE_LIVE_GPU_MAX_WAIT_SECS,
    MAX_LIVE_GPU_DOWNLOAD_BYTES, STANDARD_COMFYUI_NODES,
};
pub use film_graph_builder::{
    build_film_graph, film_recipe_engine, film_recipe_engine_from_roles, is_valid_film_steps,
    is_valid_h3_frame_count,
    normalize_graph_for_comparison, validate_compiled_comfy_graph, validate_film_graph_spec,
    FilmGraphSpec, DEFAULT_FILM_FILENAME_PREFIX, ENGINE_MINIMAX_H3_FL2VA,
    ENGINE_MINIMAX_H3_REF2VA, FL2VA_LORA_4STEP, FL2VA_LORA_8STEP, FL2VA_UNET, H3_AUDIO_VAE,
    H3_CLIP_NAME, H3_VIDEO_VAE, MAX_FILM_REF_IMAGES, REF2VA_LORA_4STEP, REF2VA_LORA_8STEP,
    REF2VA_UNET,
};
pub use gpu_batch_scheduler::{
    canonical_gpu_machine_name, gpu_machine_lock_path, partition_jobs_into_portions,
    GpuMachineLock, RenderBatchJob, DEFAULT_PORTION_BUDGET_SECS, DEFAULT_PORTION_RELEASE_PAUSE_MS,
};
pub use hardware_probe::{
    classify_vram_gib, filter_and_classify_slots, parse_ncue_json_snapshot, parse_nvidia_smi_csv,
    probe_cluster_slots, probe_host_and_cluster_gpus, probe_local_gpus, HardwareProbePolicy,
    HardwareProbeResult, HardwareTier, LocalGpuSample, LocalProbeOutcome, ProbedGpuSlot,
    RichClusterConfig, PROBE_SOURCE_CLUSTER_CONFIG, PROBE_SOURCE_CPU_FALLBACK,
    PROBE_SOURCE_NCUE_JSON, PROBE_SOURCE_NVIDIA_SMI,
};
pub use model_dispatch::{
    plan_production_phase, prepare_gpu_job_ticket, BatchProductionPlan, ComfyUiPayloadBuilder,
    ComfyUiPayloadRequest, GpuJobTicket, GpuTicketMode, LocalFileDropResolver, PlannedStageJob,
    ProductionPhase, ResolvedDropFile,
};
pub use models::{
    default_still_providers, default_tts_providers, ModelBackendKind, ModelCatalog, ModelProfile,
    ModelStage, StillProviderEntry, TtsProviderEntry, MODELS_V1_FILENAME, SCHEMA_MODELS_V1,
};
pub use pipeline_binder::{
    apply_probe_to_cluster_config, bind_pipeline_for_hardware, probe_and_bind_pipeline,
    rank_slots_load_balanced, HardwareBindingReport, ProviderBinding, StageBinding,
    SCHEMA_HARDWARE_BINDING,
};
pub use tts_provider::{
    build_tts_dry_run_plan, execute_tts_synth, resolve_synthesize_url, synthesize_mock_pcm16_wav,
    validate_wav_header, TtsProviderKind, TtsSynthPlan, TtsSynthRequest, TtsSynthResult,
    VoiceFxPreset, DEFAULT_TTS_SAMPLE_RATE, DEFAULT_TTS_TIMEOUT_SECS,
};
pub use queue::{
    is_forbidden_local_comfyui_url, list_jobs, CollectReport, CrashHook, CrashPoint,
    JobListSummary, JobManager, JobRequest, NoopCrashHook, SubmitReport, DEFAULT_MAX_TRIES,
};
pub use still_image_graph_builder::{
    build_still_graph_for_provider, build_still_image_graph, extract_png_embedded_prompt,
    validate_still_image_graph_spec, StillImageGraphSpec, DEFAULT_STILL_FILENAME_PREFIX,
    DEFAULT_STILL_HEIGHT, DEFAULT_STILL_STEPS, DEFAULT_STILL_WIDTH, STILL_CLIP, STILL_LORA,
    STILL_UNET, STILL_VAE,
};
pub use still_providers::{
    build_p_image_oss_graph, format_p_image_upsampler_template, resolve_p_image_dimensions,
    submit_ideogram46_http, validate_ideogram46_request, validate_p_image_oss_graph_spec,
    Ideogram46EditRequest, Ideogram46Transport, PImageOssGraphSpec, PImageQuantProfile,
    PImageWeights, RegionBbox, StillProviderKind, P_IMAGE_4MP_DEFAULT, P_IMAGE_4MP_SQUARE,
    P_IMAGE_8MP_16X9, P_IMAGE_8MP_DEFAULT, P_IMAGE_DEFAULT_STEPS, P_IMAGE_MANUAL_SIGMAS,
    P_IMAGE_MAX_IMAGES, P_IMAGE_TEXT_ENCODER_BF16, P_IMAGE_TEXT_ENCODER_FP8,
    P_IMAGE_TEXT_ENCODER_INT8, P_IMAGE_TEXT_ENCODER_W4A8, P_IMAGE_UNET_BF16, P_IMAGE_UNET_FP8,
    P_IMAGE_UNET_INT8, P_IMAGE_UNET_W4A8, P_IMAGE_UPSAMPLER_BF16, P_IMAGE_UPSAMPLER_INT8,
    P_IMAGE_UPSAMPLER_MAX_LENGTH, P_IMAGE_UPSAMPLER_W4A8, P_IMAGE_VAE_BF16, P_IMAGE_VAE_INT8,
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
