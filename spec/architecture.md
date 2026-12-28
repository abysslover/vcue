# VCUE Architecture Specification

Version: 0.0.1

## 1. Position and Non-Negotiable Budgets

- **Single binary, 100% Rust repository**: running `vcue` with no arguments opens the native desktop GUI directly; `vcue <command>` runs headless CLI/daemon commands. No Python, TypeScript, JS, HTML, or CSS source files live inside this repository so GitHub language detection stays 100% Rust.
- **Strict <= 100 MiB core RSS**: `vcue-memguard` and `cargo xtask budget` enforce a hard 100 MiB RSS ceiling (80 MiB warning) on `vcue` core and native GUI from `0.0.1` onward. No WebView, no Tauri, no heavy framework.
- **Contract-driven components, agile testing**: every unit under `components/<name>/` owns one responsibility behind a `SPEC.md` contract, a `[package.metadata.vcue]` manifest, lean contract tests (`tests/contract.rs`), and a `RECEIPT.json`. `cargo xtask` hashes both file content and public `pub` surface so internal refactors that preserve the contract do not cascade re-tests into dependent components.
- **External workers over clean contracts**: GPU models, ComfyUI (`127.0.0.1:18191`, `gpu1`, `reserved-llm`), Blender MCP (`ahujasid/blender-mcp` over TCP JSON-RPC), and `ffmpeg` pipes execute strictly outside the `vcue` process.

## 2. Production Workflow (Genesis v3 + Real Trial-and-Error + vcue v0.0.3)

1. **Canon Asset Bible (`vcue_assets.json`)**: per-chapter characters (4-view sheets `0/-90/+90/180`, age stages, locked wardrobe/traits), voice profiles (audition + God-vs-narrator separation metrics), and representative chapter BGM cues.
2. **Audio-First Master Clock (`vcue_timeline.json`)**: dry TTS + ForcedAligner timestamps + VAD Silence Lip-Gating (hard-clamp non-speech to `0.0`, 100-150 ms cosine fade-out) establish exact frame durations before video generation.
3. **3D Blocking & 4-View Angle Routing (`vcue-block`)**: camera-to-bone dot-product routing picks the closest 1-2 canonical views (`0/-90/+90/180`), drives Blender MCP over TCP socket for scene/pose/ID-mask export, and provides a zero-Blender CPU fallback for geometric blocking checks.
4. **One-Take Frame-Anchored Repair & Micro-Segment PNG Ledger (`vcue-grid`, `vcue-splice`)**:
   - Snap segment boundaries to `17k + 5` (MiniMax H3) or `4k + 1` (Wan) latent grids with +9 head-trim margin and ripple sync.
   - Avoid brittle programmatic video warping: when a segment fails, extract a clean prior frame near the defect, generate the next keyframe, regenerate a clean first-to-last bridge one-take video, and splice on a lossless BT.709 PNG ledger with 15-17 frame overlap RGB Gain/Bias Seam-Fade (PSNR >= 38 dB) and optional multi-band Laplacian ROI crop composite with `mask == 0` pixel-lock.
5. **Compute-Env Multi-Node Cluster Queue (`vcue-job`)**:
   - `local_a6000` (1x A6000 48 GB, `127.0.0.1:18191`)
   - `gpu1` (1x A6000 48 GB via Slurm tunnel)
   - `reserved-llm` (8x RTX 3090 24 GB: GPU 0 audio/lipsync resident, GPUs 1-6 parallel segment workers, GPU 7 strictly reserved for Reserved Local LLM and never scheduled by `vcue`, plus runtime `VCUE_RESERVED_GPUS` exclusion list)
   - Crash-safe per-job atomic JSON files (`planned` -> `submitted` -> `done`/`failed`/`lost`) with deterministic UUIDv5 pre-assignment.

## 3. Component Layers

- **Layer 0 (pure, zero OS/window/network/host deps)**: `vcue-memguard`, `vcue-gui-primitives`, `vcue-model`, `vcue-grid`, `vcue-audio`, `vcue-text`
- **Layer 1 (protocol/algorithm/external contracts)**: `vcue-block`, `vcue-splice`, `vcue-job`, `vcue-check`
- **Layer 2 (application shells)**: `src/vcue-core` (orchestrator/CLI), `src/vcue-gui` (`winit` + `softbuffer` + `cosmic-text` native workbench), `src/vcue` (single `vcue` executable)
- **Tooling**: `tools/xtask` (`cargo xtask check | hash | test | budget`)
