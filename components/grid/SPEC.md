# vcue-grid 0.0.1

Pure latent cadence snapping, Audio-First timestamp-to-frame mapping, and micro-segment ripple synchronization for `vcue`.

## Contract

1. **Latent grids.**
   - `LatentGrid::H3`: valid frame counts satisfy `frames >= 5 && (frames - 5) % 17 == 0` (e.g., 5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 260, 277).
   - `LatentGrid::Wan`: valid frame counts satisfy `frames >= 1 && (frames - 1) % 4 == 0` (e.g., 1, 5, 9, 13, ..., 81, 121).
   - `snap_up(frames, grid)` returns the smallest valid grid value `>= frames`.
   - `snap_nearest(frames, grid)` returns the closest valid grid value (rounding up on ties).
2. **Head-trim margin.** `render_frames_with_head_trim(content_frames, head_trim, grid)` returns `snap_up(content_frames + head_trim, grid)` (default `head_trim = 9`).
3. **Audio-First mapping.** `ms_to_frames_ceil`, `ms_to_frames_round`, `frames_to_ms`, and `plan_segment_from_audio` derive exact frame durations from audio durations + breath margins before video rendering, flagging `exceeds_1344_cap` when `render_frames > 277`.
4. **Ripple sync.** `ripple_sync(&mut Timeline)` enforces contiguous `start_frame` and `order` across all micro-segments and returns a `RippleReport` recording shifted segments and total frame span. `insert_segment_ripple` and `extend_segment_ripple` mutate segments and immediately re-synchronize downstream frames and linked `AudioCue` timestamps.
5. **Engine overlap profiles (`EngineOverlapProfile`).** Overlap frame counts belong to engine profiles rather than `ProjectV4`:
   - `LatentGrid::H3`: `default_overlap_frames = 22` (`17 + 5`), `min_overlap = 15`, `max_overlap = 24`.
   - `LatentGrid::Wan`: `default_overlap_frames = 17`, `min_overlap = 15`, `max_overlap = 24`.
   - `overlap_profile_for(grid)` and `overlap_profile_by_engine(engine)` resolve profiles deterministically.

## Budget

- Layer: `0`
- Memory budget: `<= 100 MiB`
- Test runtime budget: `<= 15 s`
