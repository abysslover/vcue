# VCUE (`Video + CUE`)

**English** | [简体中文](doc/readme/README.zh-CN.md) | [हिन्दी](doc/readme/README.hi.md) | [Español](doc/readme/README.es.md) | [العربية](doc/readme/README.ar.md) | [Français](doc/readme/README.fr.md) | [Português](doc/readme/README.pt.md) | [Bahasa Indonesia](doc/readme/README.id.md) | [Русский](doc/readme/README.ru.md) | [Deutsch](doc/readme/README.de.md) | [日本語](doc/readme/README.ja.md) | [Tiếng Việt](doc/readme/README.vi.md) | [한국어](doc/readme/README.ko.md)

**A single-binary, 100% Rust AI video production workbench (~20 MiB typical RSS, no Electron or WebView).**

Plan chapters, lock multi-view character sheets, verify 3D camera blocking, iterate on video takes and frame-anchored repairs, then fit voice and BGM to the finalized picture and export clean BT.709 masters with subtitles — all in one fast native desktop app and scriptable CLI. Built-in **English** and **Korean** UI (`--lang en|ko`).

![VCUE overview](doc/assets/vcue-demo.gif)

*Demo playback uses 100% synthetic sample footage generated with LTX-2.5.*

## Watch & Review on One Timeline

Review full chapters with synchronized **Voice** and **Music** waveforms, clickable chapter script lines, playback speed controls (`1x`–`1/8x`), frame stepping, and context-attached director remarks.

![Watch tab with synchronized voice and music waveforms](doc/assets/vcue-watch.png)

## 3D Spatial Blocking & Constraint Checks

Place characters, props, and cameras on a top-down 3D stage before spending GPU time. Live constraint checks verify ground contact, camera clearance, 180-degree line of action, and gaze placement, route each camera angle to the right character turnaround sheet, and optionally trigger external **Blender** depth/pose passes.

![3D Spatial Blocking and live spatial constraint gate](doc/assets/vcue-blocking.png)

## Dialogue Audio, BGM Ducking & Final Mix

Prepare voice and BGM assets upfront, then fit and align them to the finalized video edit after planning, initial generation, and iterative shot review. VCUE screens dialogue WAV files, displays per-line waveforms and loudness metrics, manages multi-region BGM ducking and silence gaps, and exports deterministic UTF-8 `.srt` subtitles.

![Audio tab with dialogue waveforms and BGM regions](doc/assets/vcue-audio.png)

## 4-Step Frame-Anchored Repair

Instead of regenerating an entire shot when a few frames glitch, mark the defect interval (`M`), pick clean before/after anchor frames, regenerate only the damaged bridge, inspect before/after seams side-by-side, and adopt the winning take non-destructively with full Undo/Redo history.

![Video tab with shot versions and 4-step frame-anchored repair](doc/assets/vcue-video.png)

## Quick Start

```sh
vcue                                # Open native desktop workbench (detached)
vcue --lang en                      # Launch with explicit UI language (en | ko)
vcue --root /path/to/project        # Open an existing workspace
vcue init-sample --out ./demo       # Create a self-contained sample workspace
vcue status --root ./demo           # Inspect chapter progress and memory usage
vcue v4-export --root ./demo        # Export selected takes + mixed audio to MP4
vcue export-subtitles --root ./demo # Export deterministic UTF-8 .srt subtitles
vcue --help                         # List all CLI commands
```

## Architecture

- **100% Rust core:** Single native executable with hand-drawn software UI (`winit` + `softbuffer` + `cosmic-text`) and a strict `<= 100 MiB` memory budget.
- **Modular workspace:** Clean contract-separated crates under `components/` and `src/`.
- **Clean external boundaries:** Heavy media and GPU tools (ComfyUI HTTP servers, Blender, `ffmpeg`) run strictly outside the core `vcue` process.

## Build & Verify from Source

Prerequisites: **Rust** toolchain and `ffmpeg` on `PATH` (for media playback, audio mixing, and MP4 export).

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
```

## Support & License

- **Sponsor:** [GitHub Sponsors](https://github.com/sponsors/abysslover)
- **License:** [MIT](LICENSE)
