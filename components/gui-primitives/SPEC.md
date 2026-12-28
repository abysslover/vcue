# vcue-gui-primitives 0.0.1: Specification

**Purpose.** Layer-0 pure software rendering primitives for the VCUE native workbench: clipped ARGB32 pixel blitting, thread-isolated dark/light theme color mapping, cached `cosmic-text` labels/buttons/tabs/hitboxes, Audio-First micro-segment timeline ruler, VAD silence lip-gating waveform painter, one-take frame-anchored splice markers, and live `<= 100 MiB` RSS meter.

## Public Surface

- Root (`vcue_gui_primitives`): palette constants (`FONT_PX`, `BACKGROUND`, `SURFACE`, `SURFACE_ALT`, `BORDER`, `TEXT_PRIMARY`, `TEXT_MUTED`, `ACCENT_BLUE`, `ACCENT_AMBER`, `ACCENT_PURPLE`, `STATUS_PASS`, `STATUS_LOOK`, `STATUS_FAIL`, `STATUS_LOCKED`), `wide(c: char) -> bool`.
- `theme`: `Choice` (`Dark`, `Light`, `System`), `Mode` (`Dark`, `Light`), `resolve`, `tone_with`, `set_mode`, `mode`, `Scope`, `scoped`, `tone`, `tone_ink`, `parse_system`.
- `pixels`: `blend`, `rect`, `rect_border`, `hline`, `vline`, `blit`, `blit_clipped`, `blit_rgb_scaled`, `color_from_argb`.
- `controls`: `Rect`, `Action` (including v0.0.4 Korean 5-tab workflow actions: `SelectTab`, `ToggleDiagnostics`, `SelectShot`, `SelectLine`, `SelectSheet`, `ToggleSheetLock`, `EditSheetFork`, `EditLineTextDemo`, `TouchLineAudio`, `ScrubFrame`, `TogglePlay`, `StepFrame`, `MarkHere`, `NudgeDefectStart`, `NudgeDefectEnd`, `LoadAnchorCandidates`, `PickBeforeAnchor`, `PickAfterAnchor`, `SetRepairBranch`, `ImportCandidateFromFile`, `SelectCompareTake`, `LoopSeamBefore`, `LoopSeamAfter`, `StopLoop`, `AdoptCandidate`, `ApproveSelectedTake`, `ExportChapter`, `Undo`, `Redo`, `SaveTimeline`, `CancelActive`, `CancelJob`, `RetryJob`, `ToggleTheme`, `Quit`), `Hit`, `ScrubZone`, `Controls` (`begin`, `width`, `text`, `text_styled`, `measure_wrapped`, `text_wrapped`, `button`, `tab_button`, `pill`, `target`, `scrub_zone`, `hit_at`), `fill`, `wrap_cols`.
- `timeline_paint`: `SegmentBar`, `SpliceAnchorKind`, `SpliceAnchor`, `VadSample`, `draw_timeline_ruler`, `draw_vad_waveform`, `draw_splice_anchors`, `format_frame_tc`.
- `meters`: `MemLevel`, `MemMeterSpec`, `GpuSlotSpec`, `draw_mem_meter`, `draw_gpu_slot`.

## Invariants

1. **Layer-0 purity**: Depends ONLY on `cosmic-text = "=0.19.0"` and `std`; zero OS windowing, network, filesystem, or host crate dependencies.
2. **Clipped drawing**: Every pixel write clips strictly inside `0..width` and `0..height` with zero panics on negative or oversized coordinates.
3. **Theme involution**: `theme::tone_with(Mode::Light, tone_with(Mode::Light, c)) == c` while preserving the alpha channel.
4. **Shape cache reuse**: Repeated identical label draws within a session reuse the shaped `cosmic-text` buffer (`controls.shapes` stays constant).
5. **Hit-test ordering**: `Controls::hit_at` resolves overlapping controls in reverse paint order (topmost wins).

## Dependencies

- `cosmic-text = "=0.19.0"`

## Contract Tests

- `tests/contract.rs`: theme involution and thread-local scope restoration, pixel clipping and alpha blend, cached `cosmic-text` label shaping and hit-testing, micro-segment timeline ruler + VAD silence-gating waveform + splice anchor rendering, and `<= 100 MiB` RSS meter level painting.
