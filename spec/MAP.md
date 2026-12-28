# VCUE Workspace Map

Single-binary, 100% Rust AI video production workbench (`vcue`) enforcing `<= 100 MiB` core RSS, contract-first components, and fail-closed safety guards.

## Component Layers (`components/`)

| Layer | Crate | Path | Responsibility |
| --- | --- | --- | --- |
| 0 | `vcue-memguard` | `components/memguard` | Pure 80/100 MiB RSS levels, loop/stall guards, zero deps |
| 0 | `vcue-gui-primitives` | `components/gui-primitives` | Pure software UI primitives, `cosmic-text` cache, i18n, `UserPrefs` |
| 0 | `vcue-model` | `components/model` | Strict `deny_unknown_fields` schemas (`ProjectV4`, `ProjectHistoryV4`, cluster/GPU policy, blocking) |
| 0 | `vcue-grid` | `components/grid` | `17k+5` (H3) / `4k+1` (Wan) latent grids, `+9` head-trim, ripple sync |
| 0 | `vcue-text` | `components/text` | Canon alignment, footnote stripping, 3-rule `tts_text`, Era 1 prompt lint |
| 0 | `vcue-audio` | `components/audio` | WAV IO, silence floor/F0/reverb, VAD lip-gating, BGM ducking, CPU prefilter |
| 1 | `vcue-block` | `components/block` | 4-view angle routing (`0/-90/+90/180`), spatial evaluator, Blender MCP & headless CLI bridge |
| 1 | `vcue-splice` | `components/splice` | One-take repair planning, seam-fade (PSNR >= 38 dB), Laplacian ROI, 2D animatics, proxy/span ffmpeg pipes |
| 1 | `vcue-job` | `components/job` | Multi-node GPU dispatcher, `:18191` & reserved-GPU locks, atomic job queue, `vcue_models.json` catalog |
| 1 | `vcue-check` | `components/check` | 2-axis/3-band verdict engine across 6 assembly failures, severity ranking, review folding |

## Application Crates (`src/`) & Tooling (`tools/`)

| Crate | Path | Responsibility |
| --- | --- | --- |
| `vcue-core` | `src/vcue-core` | Unified CLI dispatcher (22 commands), director & Markdown plan importers, v4 CRUD, pipeline, blocking ops, detached repair, BT.709 export |
| `vcue-web` | `src/vcue-web` | Default Local Web Studio (`127.0.0.1:18195`, pure-std HTTP, localhost CSRF guard, embedded UI assets, `/api/project`, `/api/edit`, `/api/blocking`, `/api/repair`) |
| `vcue-gui` | `src/vcue-gui` | Legacy native desktop workbench (`winit` + `softbuffer` + `cosmic-text`, `--native`, `--render-frame`), non-blocking bg worker, proxy ring buffer |
| `vcue` | `src/vcue` | Single executable entrypoint: Web Studio default, `--native`, `--render-frame`, or headless CLI delegation |
| `vcue-xtask` | `tools/xtask` | Pure-Rust governance: `check` (100% Rust / `<=800` lines / 0 `U+00B7` / layer DAG), `hash`, `test` (`--all` / `--stale` / `--fast`), `budget` |

## Localization & Key Data Files

- `locales/en.json`, `locales/ko.json`: Parity-verified UI strings loaded by `vcue-gui-primitives` and `vcue-web`.
- `vcue_project.json` (`vcue.project/v4`): Chapter shots, lines, sheets, takes, repairs, spatial sets, blocking specs.
- `vcue_history.json` (`vcue.history/v4`): Undo/redo stacks (32 entries), monotonic ID sequences, hash-bound seam reviews, plan path memory.
- `vcue_models.json` (`vcue.models/v1`): Pluggable 7-stage x 3-tier model catalog (`allow_live_gpu: false` default).
- `vcue_cluster.json` (optional) + `~/.config/vcue/gpu_policy.json` (or `VCUE_RESERVED_GPUS`): Cluster routing and fail-closed reserved GPU policy.
- Legacy v3 manifests (`vcue_assets.json`, `vcue_timeline.json`): Supported by `import-director` and v3 CLI diagnostics.

## Feature Lookup

| Feature | Primary Modules |
| --- | --- |
| Markdown plan / director import | `src/vcue-core/src/v4_plan_import.rs`, `v4_import.rs`, `import_director.rs` |
| 3-tier pipeline & prefilter | `src/vcue-core/src/v4_pipeline*.rs`, `components/job/src/models.rs`, `model_dispatch.rs` |
| 2D animatic, 3D blocking, Blender | `src/vcue-core/src/v4_blocking_*.rs`, `components/block/src/`, `src/vcue-web/src/api_blocking.rs` |
| One-take repair & seam verification | `src/vcue-core/src/v4_repair*.rs`, `components/splice/src/repair.rs`, `seam.rs`, `span_splice.rs` |
| BT.709 export & provenance gating | `src/vcue-core/src/v4_export.rs`, `components/model/src/v4_tiers.rs`, `v4_impact.rs` |
| GPU security & `:18191` lock | `components/model/src/cluster.rs`, `components/job/src/cluster.rs`, `queue.rs`, `model_dispatch.rs` |
