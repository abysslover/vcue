# vcue-job 0.0.1

Layer 1 job orchestration, multi-node compute dispatcher, HTTP/1.1 ComfyUI client, and agent task folder bridge for `vcue`. Budget <= 100 MiB and <= 15 s.

## Contract

1. **Compute-Env Multi-Node GPU Dispatcher (`cluster`)**:
   - Resolves allowed GPU slots dynamically from `vcue_model::ComputeClusterConfig` (`local_a6000`, `gpu1`, `reserved-llm`) via `discover_available_gpus(workload)` / `schedulable_slots(workload)` without hardcoding GPU indices.
   - Routes `AudioLipsync` workloads to `GpuRole::AudioLipsync` (e.g. `reserved-llm` GPU 0) or `GpuRole::General`, and `VideoSegment` workloads to `GpuRole::VideoSegment` (e.g. `reserved-llm` GPUs 1-6) or `GpuRole::General`.
   - **Hard safety invariant**: ANY `GpuRole::ReservedLlm` slot (e.g. `reserved-llm:gpu7`), any target listed in `VCUE_RESERVED_GPUS` (comma-separated, case-insensitive), any slot in `never_gpus`, or any node/slot with `allow == false` is STRICTLY REFUSED before any network request is made.
   - **Decision Card #9 scope note**: 10-GPU multi-node fan-out expansion is intentionally deferred until after 1-shot repair E2E completion.
2. **Crash-Safe Per-Job Atomic Queue (`queue`, `store`, `crypto`)**:
   - Assigns canonical RFC 4122 UUIDv5 job IDs from canonicalized inputs and writes `jobs/<id>.json` atomically (`planned`, chmod `0600`) BEFORE any HTTP POST.
   - `submit_all` and `collect` strictly filter workspace jobs to `job.target_gpu == endpoint.gpu_key` so multi-GPU managers sharing a workspace never submit or poll another GPU's jobs.
   - `JobStore::cancel_job` transitions `Planned`/`Submitted`/`Lost` jobs cleanly to `Failed` with `error = Some("cancelled: <reason>")` and an atomic history entry.
   - Checks `GET /queue` and `GET /history/{prompt_id}` before `POST /prompt` (0 duplicates on crash-resume).
   - Collector acquires per-job `O_CREAT | O_EXCL` locks and uses deterministic take IDs (exactly 1 output artifact per job under concurrent collectors).
   - Verifies downloaded PNG/JPEG/MP4 dimensions, frame count, and SHA-256 (marks `failed` if server lied).
   - Detects server restarts (missing from `/queue` and `/history`) -> marks `lost` and resubmits; stops after `max_tries` (default 2) with recorded error while continuing other jobs.
3. **Pure-Std HTTP/1.1 ComfyUI Client (`http`)**:
   - Uses `std::net::TcpStream` only (zero TLS/HTTP crate bloat). Supports `GET /queue`, `GET /history/{id}`, `POST /prompt`, `GET /view`.
4. **Agent Task Folder Bridge (`task`)**:
   - `tasks/{open,claimed,done,expired}/<task_id>.json` + `heartbeat.json` (12-minute connection window).
   - Atomic same-filesystem `rename(open -> claimed)` guarantees two concurrent agents can never claim the same task.
   - Stale claim expiry: 1st timeout returns to `open`, 2nd timeout moves non-user tasks to `expired` (QA tasks record `"look (no answer)"`, never `"pass"`), while user `fix_request` tasks remain in `open`.
   - Answer validator enforces schema match, registered `vcue` commands, and rejects human approval gate bypasses (`finish_approve`, `publish_approve`).
