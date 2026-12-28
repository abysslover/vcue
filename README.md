# VCUE (`vcue`)

**Video + CUE**: a single-binary, 100% Rust, component-based AI video production studio.

Run `vcue` to open the native desktop workbench directly, or `vcue <command>` for CLI, daemon, and agent workflows.

## Architecture

- **100% Rust repository**: single native executable (`vcue`) with a hand-drawn native GUI (`winit` + `softbuffer` + `cosmic-text`), pure-Rust components under `components/`, and pure-Rust `tools/xtask` build/receipt/budget tooling (no Python, no TypeScript/WebView).
- **Strict <= 100 MiB core RSS**: enforced from day one by `vcue-memguard` and `cargo xtask budget`.
- **Contract-first modular components**: every component under `components/<name>/` carries `Cargo.toml` (`[package.metadata.vcue]`), `SPEC.md`, `RECEIPT.json`, and lean contract tests (`tests/contract.rs`). `cargo xtask` hashes public `pub` surfaces so internal edits do not trigger cascading re-tests across dependents.
- **Audio-First & One-Take Frame-Anchored Repair**:
  - Canon Asset Bible (`vcue_assets.json`): 4-view character sheets, age/wardrobe traits, voice profiles, representative chapter BGM cues.
  - Audio-First Master Clock & Micro-Segment Ledger (`vcue_timeline.json`): `17k + 5` (H3) / `4k + 1` (Wan) latent grid snap, VAD + ForcedAligner Silence Lip-Gating (0.0 hard-clamp + 100-150 ms cosine fade), and one-take frame-anchored repair (pick clean prior frame -> generate next keyframe -> regenerate first-to-last bridge one-take -> splice on lossless BT.709 PNG ledger with overlap Gain/Bias Seam-Fade).
  - External tooling by clean contracts: Blender MCP socket (`ahujasid/blender-mcp`), local/cluster ComfyUI HTTP (`compute-env`), and external `ffmpeg` pipes stay strictly outside the `vcue` core process.

## Build & Verify

```sh
cargo xtask check
cargo xtask test --stale --record
cargo build --release --bin vcue
cargo xtask budget
```

## License

MIT
