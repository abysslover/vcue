# `vcue-check` Specification

Version: 0.0.1
Layer: 1 (`depends = ["vcue-model", "vcue-text", "vcue-audio", "vcue-splice"]`)
Budget: `<= 100 MiB` RSS, `<= 15 s` wall time.

## Purpose

Provide a deterministic, pure-Rust two-axis / three-band verdict engine covering all 6 VCUE assembly failure modes, with exact severity ranking, `must_review` non-folding, and strict gate enforcement.

## Public Contract

1. **Verdict Engine (`engine`)**:
   - `CheckAxis::{Time, Repeat}` and `CheckVerdict::{Pass, Look, Fail, Unmeasurable}`.
   - **Time-axis invariant**: `axis == Time` NEVER drops samples (`dropped` MUST stay empty, enforced on both deserialization via `parse_check_record` and runtime validation via `validate_check_record`). Only isolated 1-frame spikes surrounded by normal neighbors are ignored as measurement noise. Judged by longest consecutive failing run (default `>= 6` frames `Fail`, `3..=5` `Look`).
   - **Repeat-axis rule**: for `>= 3` repeated measurements of the same instant, drops the single worst outlier and averages the remainder. Exception: era/exposure yes-votes NEVER drop any `true` vote (even 1-of-3 escalates to T2).
   - **Severity ranking & folding**: exact 8-tier priority order (1: exposure/canon scripture, 2: era objects, 3: seam/pop-in/ROI pixel-lock, 4: silence lip-gating/lipsync, 5: ripple/continuity, 6: 4-view gaze/pose, 7: face, 8: rest). `must_review` segments NEVER fold; regular review list caps at 5; gate check requires 0 open items (including 0 folded).
2. **All 6 Assembly Failure Checks (`rules`)**:
   - **Failure 1 (`check_four_view_gaze_pose`)**: verifies active canonical views (`0/-90/+90/180`) exist and are locked in `AssetBible`, and evaluates time-ordered gaze/pose alignment (`>= 6` consecutive opposite frames -> `Fail`, magnitude drift -> `Look`).
   - **Failure 2 (`check_audio_silence_floor`, `check_mouth_roi_silence_motion`)**: `check_audio_silence_floor` (and compatibility alias `check_silence_lip_gating`) delegates to `vcue-audio::lip_gate::measure_silence_chatter` to verify the **WAV audio silence floor** (`silence_peak_abs == 0.0`, `audio_silence_nonzero_ratio == 0.0`, `AudioCue.silence_clamped`, `fade_ms` in `100..=150`) without claiming visual video lip stillness. `check_mouth_roi_silence_motion` checks visual video mouth-ROI frame deltas during silence (returning `Unmeasurable` when no ROI deltas are provided).
   - **Failure 3 (`check_micro_segment_ripple`)**: verifies contiguous non-overlapping `Timeline.segments` frame spans, valid `H3` (`17k+5`) / `Wan` (`4k+1`) render frame counts, `BT.709` color space consistency, and audio-first duration coverage.
   - **Failure 4 (`check_seam_psnr`)**: uses `vcue-splice::seam` (`MIN_SEAM_PSNR_DB = 38.0`, `MAX_SEAM_MOTION_DIVERGENCE = 6.0`, `MAX_SEAM_LUMA_DRIFT = 4.0`, overlap `15..=17` frames) to inspect full-overlap `SeamVerification` (`passed`, `min_overlap_psnr_db`, `max_motion_divergence`, `max_luma_drift`).
   - **Failure 5 (`check_roi_pixel_lock`)**: delegates to `vcue-splice::laplacian::verify_pixel_lock` to enforce **0 changed pixels** where `mask == 0` (`locked_changed_pixels == 0`) and valid donut ring matching.
   - **Failure 6 (`check_canon_era1`)**: delegates to `vcue-text` (`check_story` / `check_era1_text`) to verify KRV/WEB exact scripture alignment, 3-rule `tts_text`, and Era 1 vocabulary (`신석기 후기 한국`, allowing `reed-covered pit house` / `reed roof`, forbidding `초가` / `thatch`).
