# VCUE Forward Architecture: Hardware Auto-Binding & Pipeline Advisor

> Status: Implemented Architecture Specification (`v0.0.62` schema foundation -> `v0.0.65` runtime automation & GUI integration)
> Applies to: `vcue` single-binary Rust workbench (`vcue.models/v1`, `vcue_cluster.json`, `ncue json` telemetry, Lico-linked `vcue-worker`)

This specification codifies two architectural pillars that take VCUE from manually tuned GPU scripts to a self-adapting, continuously updatable AI video production workbench:

1. **Zero-Config GPU VRAM Probing -> Hardware-Matched Pipeline Auto-Binding**
2. **Lico-Linked Lightweight `vcue-worker` + Live Pipeline Update API (`pipeline-advisor` / `catalog-update`)**

Both pillars build directly on the `v0.0.62` backwards-compatible schemas (`vcue_models.json` and `vcue_cluster.json`) and fail-closed safety invariants (`reserved_gpus`, `allow_live_gpu=false` pre-GPU default, atomic JSON writes with SHA-256 provenance).

---

## 1. End-to-End Architecture Flow

```mermaid
flowchart LR
    subgraph Probe["Pillar 1: Zero-Config Hardware Binding"]
        P1["Local / Cluster Probe (ncue json, nvidia-smi, HTTP, SSH, Slurm)"]
        P2["Reserved GPU Filter (reserved_gpus, gpu_policy.json)"]
        P3["VRAM Tier Classifier (cpu-only / 12gb / 16gb / 24gb / 48gb+)"]
        P4["Auto-Binder (vcue_models.json + vcue_cluster.json)"]
        P1 --> P2 --> P3 --> P4
    end

    subgraph Advisor["Pillar 2: Lico vcue-worker Pipeline Advisor"]
        W1["vcue-worker Discovery (periodic or on-demand)"]
        W2["CatalogUpdateProposal JSON (SHA-256, license, bench)"]
        W3["User Approval (Lico Dashboard or CLI review)"]
        W4["Schema / Guard Validator (deny_unknown_fields, reserved_gpus)"]
        W5["Atomic Apply + History Archive (instant rollback)"]
        W1 --> W2 --> W3 --> W4 --> W5
    end

    W5 -->|"Updated vcue_models.json"| P4
    P4 -->|"Runnable Draft / Standard / Highlight / Still / TTS"| R1["VCUE Execution Engine (http / ssh-tunnel / slurm-srun)"]
```

---

## 2. Pillar 1: Zero-Config GPU VRAM Probing & Auto-Binding

### 2.1 Motivation

In earlier releases, operators maintained external shell wrappers, hand-edited endpoint overrides, and manually selected model quantizations per host. On heterogeneous machines (laptops, single-GPU workstations, multi-GPU nodes, and Slurm clusters), that creates avoidable misconfiguration and wasted VRAM retries.

VCUE eliminates manual wrapper scripts by probing actual compute capacity and binding the best runnable pipeline automatically on first run (or on demand via `vcue probe-hardware` / `vcue cluster probe`).

### 2.2 Discovery & Fail-Closed Exclusion

Hardware probing runs strictly through pure-Rust logic without intermediate `.sh` or Python wrappers:

1. **Local & cluster discovery**: Inspects local and multi-node GPU telemetry via `ncue json` (preferred, with real-time `free_vram_gib`, `util_pct`, and `load_1` load-balancing and fail-closed exclusion of `blocked`/offline nodes), falling back cleanly to `nvidia-smi` CSV and then `cpu-only` on hosts without GPUs, combined with declared cluster nodes in `vcue_cluster.json` across all three native transports:
   - `http`: Direct ComfyUI / TTS HTTP endpoint health and device memory probe.
   - `ssh-tunnel`: Deterministic `ssh -N -L ...` port-forward specification (`ssh_host`, `remote_endpoint`, `local_forward_port`).
   - `slurm-srun`: Deterministic `ssh <slurm_host> srun ...` execution specification (`slurm_partition`, `slurm_gres`, `slurm_mem_gb`, `slurm_cpus`, `remote_work_dir`).
2. **Mandatory reserved-GPU exclusion**: Before any slot is classified as allocatable, VCUE filters out:
   - Built-in default reservation `reserved-llm:gpu7`.
   - Per-node `reserved_gpus` declared inside `vcue_cluster.json` (for example `[7]` on a multi-GPU node hosting a local LLM).
   - Host-local policy entries from `VCUE_RESERVED_GPUS` or `~/.config/vcue/gpu_policy.json` (`$VCUE_GPU_POLICY_PATH`).
   - Any malformed policy file fails closed and blocks live GPU allocation.
3. **Independent slot identity**: All locks and bindings use `(node_id, gpu_index)` keys (for example `<sanitized_node_id>_gpu<gpu_index>.lock`), allowing distinct GPUs on the same host (such as GPU 0 and GPU 1) to run concurrently while preventing double-booking on a single GPU.

### 2.3 Canonical VRAM Tiers

Each allocatable GPU slot is assigned a `probed_vram_gib` value and a normalized `hardware_tier`:

| `hardware_tier` | Measured Free/Total VRAM | Typical Runnable Pipeline Target |
| --- | --- | --- |
| `cpu-only` | `0 GiB` (no allocatable GPU) | Mock/local-drop workflow, CPU `ffmpeg` assembly, `MAE` checks, TTS HTTP/mock |
| `12gb` | `8 - 13 GiB` | Compact quantized stills/TTS, low-res draft video or remote offload |
| `16gb` | `14 - 20 GiB` | `qwen-edit` still edits (`16 GiB`), `supertonic-3` TTS (`4 GiB`), draft video |
| `24gb` | `21 - 36 GiB` | `p-image-oss` (`w4a8`, `24 GiB`), standard video shots & repair bridges |
| `48gb+` | `>= 37 GiB` | `p-image-oss` (`int8`/`fp8`, `>= 32 GiB`, 4MP/8MP), highlight video & multi-ref passes |

Probed metadata is persisted back into `vcue_cluster.json` using optional backwards-compatible fields (`#[serde(default)]`):

```json
{
  "node_id": "workstation-a",
  "transport": "http",
  "endpoint": "http://192.0.2.10:18200",
  "reserved_gpus": [7],
  "probed_vram_gib": 48,
  "hardware_tier": "48gb+",
  "gpu_endpoints": {
    "0": "http://192.0.2.10:18200",
    "1": "http://192.0.2.10:18201"
  }
}
```

### 2.4 Auto-Binding Matching Algorithm

During auto-init or `vcue cluster probe --apply`, VCUE matches each pipeline stage (`tts_voice`, `bgm_music`, `character_sheet_4view`, `shot_keyframe`, `video_shot`, `video_repair_bridge`, `audio_prefilter`) and tier (`Draft` / `Standard` / `Highlight`) against `vcue_models.json` (`vcue.models/v1`):

1. Filter candidate providers/profiles where `min_vram_gib <= probed_vram_gib` (leaving headroom for ComfyUI/VAE overhead).
2. Require transport compatibility (`http`, `ssh-tunnel`, `slurm-srun`, or `local_file_drop` / `mock_synthetic`).
3. Rank surviving candidates deterministically:
   - Exact tier match and verified provenance (`source_provenance` present).
   - Highest compatible `preferred_resolution` and recommended `quant` (`int8` / `fp8` / `w4a8` / `bf16`).
   - Lowest failure/memory pressure margin when multiple candidates tie.
4. Emit a ready-to-run binding report showing:
   - Selected `(node_id, gpu_index)` and transport plan per stage.
   - Chosen `provider`, `quant`, `min_vram_gib`, and `preferred_resolution`.
   - Any excluded `reserved_gpus` and why a fallback profile was selected (if VRAM constrained).
5. Preserve `allow_live_gpu=false` as the safe default for freshly initialized workspaces until the operator explicitly enables live execution.

---

## 3. Pillar 2: Lico `vcue-worker` & Live Pipeline Update API

### 3.1 Motivation

Open-weight image, video, and TTS models, quantization recipes (`int8`, `fp8`, `w4a8`, `nvfp4`), and ComfyUI node graphs evolve faster than desktop application release cycles. Hardcoding model catalogs forces frequent binary releases just to adopt a better checkpoint or workflow.

To keep VCUE current without compromising stability or reproducibility, VCUE delegates model/workflow discovery to a dedicated lightweight **Lico-linked research worker (`vcue-worker`)** that proposes verifiable, auditable catalog patches rather than silently mutating runtime configs.

### 3.2 `vcue-worker` Responsibilities & Boundaries

- **Execution cadence**: Triggered periodically on a schedule or on demand from Lico or `vcue pipeline-advisor`.
- **Lightweight scope**: Read-only discovery of newly released models, quantizations, ComfyUI graph contracts, VRAM measurements, and license terms.
- **Strict isolation**: `vcue-worker` never executes arbitrary shell scripts, never edits workspace `vcue_models.json` directly, never touches `reserved_gpus`, and never bypasses `allow_live_gpu`.
- **Output artifact**: Emits a single deterministic `CatalogUpdateProposal` JSON document for review.

### 3.3 `CatalogUpdateProposal` Patch Contract

Every proposal produced by `vcue-worker` must satisfy a strict, verifiable contract (`vcue.catalog_proposal/v1`):

| Field | Type | Purpose |
| --- | --- | --- |
| `schema` | `string` | Fixed identifier: `"vcue.catalog_proposal/v1"` |
| `proposal_id` | `string` | Stable unique identifier (for example `prop-2027-01-01-001`) |
| `catalog_version` | `string` | Target semantic/date catalog version written into `vcue_models.json` |
| `base_catalog_sha256` | `string` | Exact SHA-256 of the workspace `vcue_models.json` this patch applies against (prevents stale overwrites) |
| `created_at_utc` | `string` | RFC-3339 generation timestamp |
| `worker_id` | `string` | Identifier/version of the producing `vcue-worker` run |
| `changes` | `array` | Structured list of candidate model/provider diffs (`add` / `update` / `deprecate`) |
| `changes[].stage_or_kind` | `string` | Pipeline stage or provider slot (`still_providers`, `tts_providers`, `video_shot`, etc.) |
| `changes[].provider` | `string` | Provider ID (for example `p-image-oss`, `qwen-edit`, `ideogram-4.6`, `supertonic-3`) |
| `changes[].min_vram_gib` | `u32` | Minimum measured VRAM required to run safely |
| `changes[].quant` | `string` | Quantization identifier (`int8`, `fp8`, `w4a8`, `bf16`, etc.) |
| `changes[].preferred_resolution` | `string` | Recommended output resolution (for example `3840x2176`, `2720x1536`, `1344x768`) |
| `changes[].license` | `string` | SPDX or explicit usage license label (for example `Apache-2.0`, `MIT`, `OpenRAIL`) |
| `changes[].benchmark_summary` | `string` | Concise measured latency, VRAM peak, and quality delta vs current baseline |
| `changes[].source_provenance` | `array` | Verifiable source references (`url`, `sha256`, `retrieved_at_utc`, `artifact_kind`) |

Example minimal proposal payload:

```json
{
  "schema": "vcue.catalog_proposal/v1",
  "proposal_id": "prop-2027-01-01-001",
  "catalog_version": "2027.01.01.1",
  "base_catalog_sha256": "<sha256-of-current-vcue_models.json>",
  "created_at_utc": "2027-01-01T10:00:00Z",
  "worker_id": "vcue-worker/0.1",
  "changes": [
    {
      "op": "update",
      "stage_or_kind": "still_providers",
      "provider": "p-image-oss",
      "min_vram_gib": 24,
      "quant": "w4a8",
      "preferred_resolution": "3840x2176",
      "license": "Apache-2.0",
      "benchmark_summary": "Peak VRAM reduced 32 GiB -> 24 GiB at 8 steps with equivalent sharpness",
      "source_provenance": [
        {
          "url": "https://example.org/models/p-image-oss-w4a8",
          "sha256": "<sha256-of-model-card-or-workflow-json>",
          "retrieved_at_utc": "2027-01-01T09:55:00Z",
          "artifact_kind": "comfyui_workflow"
        }
      ]
    }
  ]
}
```

### 3.4 Safe Approval, Atomic Apply & Instant Rollback Lifecycle

No proposal is ever auto-applied silently in production workspaces. Updates follow a 5-step transactional lifecycle:

1. **Surface**: `vcue-worker` stores the proposal in the workspace queue (`.vcue/catalog-proposals/<proposal_id>.json`) and notifies the operator via either:
   - **Lico Dashboard card**: Displays side-by-side diffs (`provider`, `min_vram_gib`, `quant`, `preferred_resolution`, `license`, `benchmark_summary`, provenance links) with Approve / Reject actions.
   - **CLI**: `vcue catalog-update review <proposal_id>` (read-only diff + validation summary).
2. **Validate (fail-closed gate)**: Before apply, `vcue` checks:
   - Exact match between `base_catalog_sha256` and current `vcue_models.json` (rejects drifted base catalogs).
   - Strict `deny_unknown_fields` deserialization and zero middle dots (`U+00B7`) or forbidden local paths.
   - Every change carries non-empty `license` and at least one `source_provenance` entry with URL and SHA-256 hash.
   - Reserved-GPU invariants remain intact (`reserved_gpus` and `allow_live_gpu` cannot be weakened by a catalog patch).
   - Hardware compatibility check against probed `hardware_tier` flags warnings if a candidate exceeds available VRAM.
3. **Archive**: Copies the current `vcue_models.json` verbatim into `.vcue/catalog-history/<prev_catalog_version>_<sha256_prefix>.json` with a ledger entry recording timestamp, previous hash, new hash, and `proposal_id`.
4. **Atomic apply**: Serializes the merged catalog and writes it via `save_json_atomic` (temp file + fsync + atomic rename) to `vcue_models.json`. Active in-flight render jobs retain the snapshot they started with, so updates never corrupt running queues.
5. **Instant rollback**: `vcue catalog-update rollback [--to <catalog_version_or_sha>]` validates the archived snapshot's SHA-256 and atomically restores it to `vcue_models.json` with zero downtime and full audit provenance.

### 3.5 Delivered CLI & Diagnostics GUI Surface (`v0.0.65`)

```sh
vcue probe-hardware --root /work/project [--apply] [--include-remote-ssh] [--dry-run] [--json]
vcue cluster probe --root /work/project [--apply] [--include-remote-ssh] [--dry-run] [--json]
vcue pipeline-advisor --root /work/project [--refresh] [--lico-session <name>] [--dry-run] [--json]
vcue catalog-update list --root /work/project [--json]
vcue catalog-update review <proposal_id> --root /work/project [--vram <gib>] [--json]
vcue catalog-update apply <proposal_id> --root /work/project [--dry-run] [--vram <gib>] [--json]
vcue catalog-update rollback --root /work/project [--to <version_or_sha>] [--dry-run] [--json]
```

In the native desktop workbench (`vcue`), the **Diagnostics (`[d]`)** overlay renders a non-blocking **Hardware Auto-Binding / Pipeline Advisor** panel displaying the probed VRAM tier badge, probe source (`ncue-json` / `nvidia-smi` / `cluster-config` / `cpu-fallback`), load-balanced lead slot, bound still/TTS providers, catalog version, and pending proposal count (refreshed asynchronously off the UI thread).

All commands follow the repository's single-binary Rust contract, support `--json` and `--dry-run`, and never require external Python or shell wrappers.

---

## 4. Roadmap: `v0.0.62` Foundation -> `v0.0.65` Delivered Automation

| Capability Area | `v0.0.62` Foundation | `v0.0.65` (Delivered) |
| --- | --- | --- |
| Still-image providers | Pluggable `p-image-oss` (`PH3ImageConditioning`, `upsample`, 4MP/8MP, `int8`/`fp8`/`w4a8`/`bf16`), `qwen-edit`, `ideogram-4.6` | Auto-select optimal still provider + quant from probed `hardware_tier` via `bind_pipeline_for_hardware` |
| Spatial set & object continuity | `SpatialSet` master auto-inheritance (`add-set-ref -> live-gpu-still`) with `--no-set-ref` / `--set-ref` / `--ref` | Canonical `3. Objects` tab + `vcue objects` CLI integrated into `live-gpu-still` and hardware-bound pipelines |
| Cluster transports & probing | Native `vcue_cluster.json` transport profiles (`http` / `ssh-tunnel` / `slurm-srun`) + `reserved_gpus` hard guard | Live `ncue json` multi-node/GPU load-balanced probing + `nvidia-smi` / `cpu-only` fallback via `vcue probe-hardware` / `vcue cluster probe` |
| Concurrent GPU locking | Independent `(node_id, gpu_index)` locks in `render-batch-queue` / `live-gpu` | Real-time load-balanced slot ranking (`free_vram_gib DESC`, `util_pct ASC`, `load_1 ASC`) with fail-closed reserved-GPU exclusion |
| TTS & voice FX | `Supertonic-3` provider + built-in `god_cathedral_v1` FFmpeg FX chain + SHA-256 provenance | Advisor-managed TTS model/voice-profile updates via `CatalogUpdateProposal` |
| Seam QA & repair | Pure-Rust `MAE` pop/jump detection + silent-span `first+last` bridge planning/stitching | Hardware-tier-aware stage binding for `video_shot` and `video_repair_bridge` |
| Forward catalog schema | Backwards-compatible `min_vram_gib`, `quant`, `preferred_resolution`, `catalog_version`, `source_provenance` on `vcue_models.json` | Delivered `vcue pipeline-advisor [--refresh]` + transactional `vcue catalog-update list\|review\|apply\|rollback` with SHA-256 ledger & instant rollback |
| Forward cluster schema & GUI | Backwards-compatible `probed_vram_gib` / `hardware_tier` fields prepared on `vcue_cluster.json` | Safe `--apply` cluster metadata persistence + non-blocking Diagnostics (`[d]`) Hardware Advisor GUI panel + Lico Decision Card export |

---

## 5. Non-Negotiable Safety & Hygiene Invariants

- **Fail-closed GPU protection**: `reserved_gpus`, built-in `reserved-llm:gpu7`, and `~/.config/vcue/gpu_policy.json` can never be overridden by hardware auto-binding or `CatalogUpdateProposal` patches.
- **No silent mutations**: `vcue-worker` proposes; the user approves. Every applied change is SHA-256 verified against its base catalog and archived for instant rollback.
- **Backwards compatibility**: All forward fields use `#[serde(default)]` so existing `vcue_models.json` and `vcue_cluster.json` workspaces load cleanly without migration scripts.
- **Pure Rust & portable paths**: Zero Python, JS/TS, or `.sh` wrappers; zero hardcoded machine-specific absolute paths in manifests or specs (use neutral `/work/...` and `~/.config/vcue/...` conventions).
- **Deterministic provenance**: Every active model catalog, probed cluster slot, and synthesized media artifact records SHA-256 provenance and source references.
