# vcue-splice 0.0.1

Layer 1 one-take frame-anchored repair and lossless BT.709 PNG ledger splicing component for VCUE.

## Contract

1. **One-Take Frame-Anchored Repair Planner (`repair`)**:
   - **Coordinate contract**: `plan_one_take_repair` accepts **segment-local** defect coordinates `[0, segment.duration_frames]` and always emits **segment-local** anchors (`prior_clean_frame`, `next_keyframe`, `splice_span`). Out-of-range defect coordinates are rejected with explicit segment-local and timeline span diagnostics.
   - `timeline_to_local_repair_range` and `plan_one_take_repair_timeline` convert **timeline-absolute** defect frames (`[segment.start_frame ..= segment.start_frame + segment.duration_frames]`) into segment-local coordinates before planning.
   - Selects a clean `prior_clean_frame` anchor before the defect, computes `next_keyframe` after the defect, snaps the first-to-last bridge one-take length to the target latent grid (`17k + 5` H3 or `4k + 1` Wan) via `vcue-grid` with `+9` head-trim margin, and records the lossless BT.709 PNG ledger splice span and overlap length (`15..=24` frames, supporting H3 `22f = 17 + 5`).
2. **15-24f Overlap RGB Gain/Bias Seam-Fade & Full-Overlap Verifier (`seam`)**:
   - Operates on packed RGB8 BT.709 frames (`RgbFrame`).
   - Enforces overlap window `15..=24` frames (`DEFAULT_OVERLAP_FRAMES = 16`, `MAX_OVERLAP_FRAMES = 24`).
   - Fits per-channel linear RGB gain and bias (`dst = gain * src + bias`) on overlap frame 0, then verifies ALL `overlap_frames` frames (`verify_seam_overlap` / `SeamOverlapAccumulator`):
     - `min_overlap_psnr_db >= 38.0 dB` (`MIN_SEAM_PSNR_DB = 38.0`; `matched_boundary_psnr_db == min_overlap_psnr_db` so frame 0 never hides later divergence).
     - `mean_overlap_psnr_db` averaged across all overlap frames (infinite values clamped to `99.0 dB`).
     - `max_motion_divergence <= 6.0` (`MAX_SEAM_MOTION_DIVERGENCE = 6.0`, signed temporal delta mismatch across `1..overlap_frames` on 0..255 scale).
     - `max_luma_drift <= 4.0` (`MAX_SEAM_LUMA_DRIFT = 4.0`, max mean BT.709 brightness difference across `0..overlap_frames`).
3. **Multi-Band Laplacian Pyramid ROI Crop Composite (`laplacian`)**:
   - Computes per-channel RGB gain and bias over the 12-pixel annular donut ring (`1..=12 px` outside `mask > 0` where `mask == 0`).
   - Blends color-matched ROI patch into base frame across a 4-level separable Gaussian/Laplacian pyramid (`[1, 4, 6, 4, 1] / 16` kernel).
   - Enforces strict bit-exact `mask == 0` pixel-lock (`locked_changed_pixels == 0`) with an explicit verifier `verify_pixel_lock`.
4. **External `ffmpeg` Pipe Command Builder (`ffmpeg_pipe`)**:
   - Builds deterministic argument vectors (`Vec<String>`) for extracting lossless BT.709 PNG ledgers (`-start_number 0`) and assembling final BT.709 video + audio streams without decoding/encoding video inside the `vcue` core process.
5. **Bounded Frame Ring Buffer (`ring_buffer`)**:
   - `FrameRingBuffer` enforces both frame-count (`DEFAULT_RING_MAX_FRAMES = 16`) and byte-budget (`DEFAULT_RING_MAX_BYTES = 32 MiB`) eviction ceilings with `push`, `get`, `nearest_prior_clean`, `estimated_bytes`, and `load_window_from_png_ledger` supporting `frame_%06d.png` and `frame_%05d.png`.
6. **External `ffmpeg` One-Take Repair E2E Executor (`pipeline`)**:
   - Locates external `ffmpeg` via `find_ffmpeg_bin()` (`VCUE_FFMPEG` -> `$HOME/bin/ffmpeg` -> `PATH`).
   - Provides lossless RGB8 PNG I/O (`read_rgb_png`, `write_rgb_png`) and external `ffmpeg` ledger extract/assemble/synthetic-MP4 helpers.
   - `execute_one_take_repair_on_ledger` verifies bounded ring-buffer anchors (`prior_clean_frame`, `next_keyframe`), splices the repair span with 15-24f Gain/Bias Seam-Fade (`PSNR >= 38.0 dB`) and optional Laplacian ROI pixel-lock composite, and assembles the final BT.709 MP4 via external `ffmpeg`.
7. **672x384 External `ffmpeg` Proxy Decoder & Anchor Candidate Extractor (`proxy`)**:
   - `probe_video_info` queries video dimensions, FPS, and exact frame count via external `ffprobe` (or `ffmpeg -i` fallback).
   - `decode_proxy_window` streams `count` frames scaled to `PROXY_WIDTH x PROXY_HEIGHT` (`672x384`, `rawvideo rgb24`) directly from external `ffmpeg` stdout into a bounded `FrameRingBuffer` (`<= 24 MiB`, `DEFAULT_PROXY_RING_FRAMES = 24`, zero temp PNGs).
   - `extract_anchor_candidates` returns up to 5 evenly-spaced visual candidate frames before `defect_start` and up to 5 after `defect_end`, flagging one recommended candidate per side without auto-locking.
   - `measure_playback_rss_profile` streams continuous 24-frame `672x384` proxy windows across a video and measures `VmRSS` / `VmHWM` and peak ring bytes (`<= 100 MiB`).
8. **Repair-Span-Only PNG Ledger & 2-Branch Full-Shot Candidate Splicer (`span_splice`)**:
   - `splice_repair_candidate_mp4` extracts PNG frames ONLY for the repair span + entry/exit overlap zones (never dumping an entire shot to PNG).
   - Supports `SpliceBranch::KeepAfter { after_frame }` (trims excess grid frames, verifies both entry and exit seams, preserves exact `total_shot_frames`) and `SpliceBranch::RegenerateToCut` (entry seam + color-matched tail to shot end).
   - Supports `allow_failed_seam_for_comparison` so GUI can build failing candidates for side-by-side comparison with honest FAIL badges while strict mode rejects failed seams.
   - Assembles an already-spliced full-shot BT.709 MP4 via external `ffmpeg` frame-accurate concat of prefix + repaired span + optional suffix.
9. **Budgets**: `<= 100 MiB` RSS, `<= 15 s` contract tests, zero `unsafe`, zero in-process video codecs.
