# vcue-model 0.0.1

Core data contracts, validation invariants, and atomic versioned JSON IO for `vcue`.

## Contract

1. **Strict schemas.** Every serialized struct uses `#[serde(deny_unknown_fields)]` and declares an explicit schema tag (`vcue.assets/v1`, `vcue.timeline/v1`, `vcue.cluster/v1`, `vcue.story/v1`, `vcue.footnotes/v1`, `vcue.pronounce/v1`, `vcue.project/v4`, `vcue.history/v4`).
2. **Canon Asset Bible (`vcue_assets.json`).** Models Genesis v3 draft metadata, characters with 4-view canonical sheets (`0`, `-90`, `+90`, `180`), age stages (with `face_from` inheritance), wardrobe traits, voice profiles, props, places, and chapter representative BGM cues.
3. **Audio-First Master Clock & Micro-Segment Ledger (`vcue_timeline.json`).** Models `AudioCue` timestamps and VAD silence clamping metadata, 3-5 s `MicroSegment` entries referencing `LatentGrid` (`H3` = `17k+5`, `Wan` = `4k+1`) and lossless `ColorSpace::Bt709` PNG ledgers, plus `OneTakeRepair` records (`prior_clean_frame`, `next_keyframe`, `bridge_take`, `splice_span`, `overlap_frames`, `seam_psnr_db`, optional `roi_crop`).
4. **Minimal v0.0.4 Project Schema & Lineage (`v4`, `vcue_project.json`, `vcue.project/v4`).**
   - Minimal persistent structs: `FileRef`, `ShotAnchor`, `BgmRegion`, `Chapter`, `Line`, `ShotLineRef`, `Shot`, `TakeOrigin`, `Recipe`, `Take`, `RepairAfter` (`KeepAfter { frame }` | `RegenerateToCut { keyframe }`), `Repair`, `FourViews`, `Sheet`, and `ProjectV4`.
   - Excludes transient/engine/hardware concerns (no GPU numbers, job status, overlap lengths, full PNG lists, PSNR values, Blender fields, generic node graphs, or multi-user locks).
   - `ProjectV4::validate` checks schema tag, positive fps/width/height, unique IDs across shots/lines/takes/repairs/sheets, valid shot/take references, and take-relative 0-based half-open repair bounds `[defect[0], defect[1])`.
   - `computed_shot_spans` and `resolve_bgm_region_frames` dynamically derive chapter timeline positions from `chapter.shot_ids` order so upstream shot edits automatically shift downstream BGM spans.
   - `append_take` enforces `Take` immutability (duplicate `take.id` rejected).
   - `update_sheet_preserving_locked` creates a new unlocked versioned `Sheet` (`{base}_v{n}`) when `locked == true`, leaves the old locked sheet untouched for lineage, and updates `Shot.sheet_ids` without deleting `approved_take_id`.
   - `compute_take_stale_status` and `compute_change_impact` dynamically compute `StaleStatus` (`Fresh`, `NeedsRefresh { reasons }`, `Indeterminate`) and `ChangeImpactReport` with concise Korean summaries without persisting stale flags in JSON.
   - Pure-Rust streaming `sha256_file(&Path)` and `FileRef::from_file(path, rel_path)` keep Layer 0 dependency-free.
5. **Persistent Undo History & Seam Review Guard (`v4_history`, `vcue_history.json`, `vcue.history/v4`).**
   - `ProjectHistoryV4`, `HistoryEntry`, and `SeamReviewProgress` store undo/redo stacks (capped at 32 entries), UI cursor state, and per-candidate seam review checks (`"{repair_id}:{candidate_take_id}"`).
   - `can_adopt_candidate` requires both `before_checked && after_checked` for `RepairAfter::KeepAfter` and `before_checked` for `RepairAfter::RegenerateToCut`.
6. **Compute Cluster Safety (`ComputeClusterConfig`).** Models `local_a6000`, `gpu1`, and `reserved-llm` 8x3090 slots (`AudioLipsync`, `VideoSegment`, `ReservedLlm`). Deserialization via `try_from` strictly refuses enabling any `ReservedLlm` GPU (including `reserved-llm:gpu7`), any target listed in `VCUE_RESERVED_GPUS`, or any entry in `never_gpus`.
7. **Atomic versioned IO.** Writes to a temporary file in the target's parent directory (never hardcoding `/tmp`) and renames atomically, backing up prior versions into a sibling `.versions/` directory when `save_json_versioned` is used.
8. **Zero middle dot U+00B7.** `contains_middle_dot` checks serialized data for forbidden `U+00B7`.

## Budget

- Layer: `0`
- Memory budget: `<= 100 MiB`
- Test runtime budget: `<= 15 s`
