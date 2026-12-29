# VCUE Agent Protocol (`Pri-Director-Critique` <-> VCUE)

Machine-readable CLI, workspace, and local HTTP contract for AI agents driving VCUE headlessly alongside human review in Local Web Studio (`127.0.0.1:18195`).

## 1. Entrypoints & Global Flags

- **Local Web Studio (default UI)**: `vcue [--root <dir>] [--port 18195] [--lang en|ko] [--no-open] [--demo]` (`VCUE_NO_OPEN=1` suppresses browser launch; `vcue --native` launches legacy desktop GUI).
- **Headless Agent CLI**: `vcue <command> [flags] --root <dir> --json [--dry-run]`.
- **Offscreen Frame Probe**: `vcue --render-frame <out.png> [--root <dir>] [--tab 0..4] [--width W] [--height H] [--json]`.

## 2. Core Agent Commands

| Command | Purpose | Key Flags |
| --- | --- | --- |
| `import-plan` | Initialize `vcue.project/v4` from structured Markdown plan | `--plan <file.md> --out <dir>` |
| `import-v4` | Import read-only director episode into v4 + `vcue_models.json` | `--director-root <dir> --episode <id> --out <dir>` |
| `init-sample` | Generate CPU-only synthetic v4 sample workspace | `--out <dir>` |
| `v4-status` | Inspect shots, selected/approved takes, stale impact, undo depth | `--root <dir>` |
| `models-status` | Inspect 7x3 model catalog, active backend, `allow_live_gpu` lock | `--root <dir>` |
| `tier-plan` | Audit 3-tier readiness and plan Draft/Standard/Highlight/Repair batches | `--root <dir>` |
| `tier-set` | Change shot target tier (`draft|standard|highlight`) with undo | `--shot <id> --tier <tier>` |
| `run-stage` | Execute one stage (`tts|bgm|sheet|keyframe|video|repair|prefilter`) | `--stage <s> [--tier <t>] [--shot <id>] --backend mock|drop|comfyui` |
| `batch-phase` | Run phased batch (`draft|standard|highlight|repair`) | `--phase <p> [--backend mock|drop|comfyui] [--limit <n>]` |
| `prefilter` | CPU DSP audio prefilter across voice lines and BGM | `[--shot <id>] --root <dir>` |
| `v4-export` | Export selected takes + mixed audio to BT.709 MP4 | `--out <mp4> [--mode final|draft] [--overwrite]` |
| `check` / `doctor` | Contract checks, memguard RSS, Era 1 text lint, GPU safety | `--root <dir>` |
| `commands` | Machine-readable registry of all 22 CLI commands | `--json` |

## 3. `--json` Contract & Exit Codes

- **Success (`exit 0`)**: stdout emits pretty JSON containing `"status": "ok"` (or `"status": "dry_run"` when `--dry-run` is set) plus typed fields (`report`, `shots`, `unapproved_shots`, `tier_summary`, `phases`, `undo_depth`).
- **Error (`exit 1` or `2`)**: with `--json`, stdout emits `{"status": "error", "command": "<id>", "error": "<reason>"}`; without `--json`, stderr emits `vcue <cmd> error: <reason>`.
- **Exit Codes**:
  - `0`: Command succeeded (`ok` or `dry_run`).
  - `1`: Runtime, validation, IO, or safety-gate failure (missing files, `gen_08` refusal, reserved GPU policy block, unapproved/mock final export block, failed `check`/`doctor`).
  - `2`: CLI usage error (unknown command, invalid enum value, missing required flag).

## 4. Workspace Layout

```text
<workspace>/
  vcue_project.json   # vcue.project/v4 canonical project state (atomic writes)
  vcue_history.json   # vcue.history/v4 undo/redo stacks, monotonic seqs, seam reviews
  vcue_models.json    # vcue.models/v1 7 stages x 3 tiers + allow_live_gpu lock
  blocking/           # blocking/keyframes/, 2D animatic MP4s, Blender stage outputs
  audio/              # append-only dry voice WAVs and chapter BGM cues
  media/takes/        # append-only video takes (plus media/candidates/ for repair bridges)
  work/               # detached splice/render scratch and atomic job files
  exports/            # verified BT.709 MP4 exports (draft preview & final master)
```

## 5. Safe Agent & Single-Click Live GPU Workflow

1. **Inspect & Dry-Run First**: Query `v4-status --json`, `models-status --json`, and `tier-plan --json`, and preview mutating commands with `--dry-run --json`.
2. **Pre-GPU Default**: New workspaces default to `allow_live_gpu: false` (`mock` / `drop` backends) and `local_a6000` `allow: false`. Agents must never bypass `gen_08`, `:18191` policy gates, or reserved GPU guards.
3. **Single-Click Live GPU Prerequisites**: Live ComfyUI submission requires:
   - A local reserved GPU policy configured via `VCUE_RESERVED_GPUS` or `~/.config/vcue/gpu_policy.json` (fail-closed if absent or empty).
   - Explicit double-lock unlock: `vcue_models.json` (`allow_live_gpu: true`) plus explicit human/operator live-run confirmation; never target `ReservedLlm` GPUs, and only target exact `http://127.0.0.1:18191` when `gpu_policy.json` explicitly configures `"approved_local_endpoint": "http://127.0.0.1:18191"` and `vcue_cluster.json` enables the local GPU.
4. **Human-in-the-Loop Approval**: Agents may stage takes, run `prefilter`, and prepare repair candidates, but must NEVER auto-approve takes or overwrite original assets. Hand off to human review in Local Web Studio (`/api/project`, `/api/edit/*`, `/api/blocking/*`, `/api/repair/*`, protected by localhost CSRF checks) before running `v4-export --mode final`.
