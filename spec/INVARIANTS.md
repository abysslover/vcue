# VCUE Non-Negotiable Invariants & Regression Ledger

Every change must preserve these security, data-integrity, and engineering invariants. Violations are release blockers enforced by `cargo xtask check`, `cargo xtask test --fast`, and full R3-R7 audit suites.

## 1. Repository, Architecture & Runtime Hygiene

- **100% Rust Repository**: Zero `.py`, `.ts`, `.tsx`, `.js`, `.mjs`, `.cjs`, `.html`, `.css`, or `.sh` source files anywhere in the repo (`cargo xtask check`).
- **Source Limits**: Every `.rs` file must stay `<= 800` lines; zero middle dots (`U+00B7`) in `.rs`, `.toml`, `.md`, or `.json`; zero hardcoded system temp paths (always resolve via `TMPDIR`).
- **Layer DAG & Memory Budget**: Component dependencies are acyclic; Layer 0 crates never depend on Layer 1 or host/UI/network crates (`winit`, `tokio`, `reqwest`, `axum`, `tauri`). Core `vcue` peak RSS stays `<= 100 MiB` (`80 MiB` warning) via `vcue-memguard` and `cargo xtask budget`.

## 2. Security & Protected Resource Guards

- **Fail-Closed Reserved GPU Policy**:
  - Live GPU submission is refused unless a local policy is configured via `VCUE_RESERVED_GPUS` or `~/.config/vcue/gpu_policy.json` (`$VCUE_GPU_POLICY_PATH`).
  - `GpuRole::ReservedLlm`, `reserved-llm:gpu7`, `never_gpus`, and any policy-listed target cannot have `allow = true` at deserialization (`ComputeClusterConfig`) or dispatch (`ClusterDispatcher`, `JobManager`).
- **Policy-Gated `:18191` Loopback Lock**:
  - By default, `JobManager`, `LiveComfyAdapter`, `live-gpu-shot`, `live-gpu-still`, and `render-batch-queue` refuse every local/loopback host on port `18191` (`127.0.0.0/8`, `0.0.0.0`, `0`, `localhost`, `*.localhost`, `[::1]`, `[::]`, `[::ffff:127.*]`, `[::ffff:0.0.0.0]`), even when `allow_live_gpu = true` or when `:18191` is written into `approved_endpoint`.
  - Exact `http://127.0.0.1:18191` is permitted ONLY when `gpu_policy.json` explicitly configures `"approved_local_endpoint": "http://127.0.0.1:18191"` AND `allow_live_gpu = true` AND `vcue_cluster.json` permits the node/GPU (defaults in `cmd_helpers.rs` and `director_schema.rs` remain `allow: false`) AND the target is not a reserved GPU. All non-canonical `:18191` aliases, missing/corrupt policy files, and `approved_endpoint: "...:18191"` remain unconditionally refused.
- **Live GPU Double-Lock**:
  - ComfyUI HTTP submission requires BOTH `vcue_models.json` (`allow_live_gpu: true`) AND runtime opt-in (`with_allow_live_gpu(true)`). Pre-GPU defaults keep `allow_live_gpu: false`.
- **Single-Job Interactive Buttons vs Policy-Capped Batch Queue (`render-batch-queue`)**:
  - Interactive live GPU entrypoints (`live-gpu-shot`, `live-gpu-still`, GUI, and Web Studio buttons) remain strictly **1 job per explicit click**.
  - Multi-job sequential GPU submission is permitted ONLY through the dedicated `render-batch-queue` command, which fails closed unless `gpu_policy.json` specifies a positive `max_batch_jobs` ceiling and `jobs.len() <= max_batch_jobs` (otherwise 0 jobs are submitted).
  - `render-batch-queue` re-validates `allow_live_gpu`, reserved GPU policy, `vcue_cluster.json` (`allow: false`), and the policy-gated `:18191` loopback lock on every job, stops a GPU queue after 4 consecutive errors, caps retries at 3 tries per job, acquires `$TMPDIR/g9/<machine>.lock` (`gpu1.lock` / `local.lock`) via `flock` per ~80s portion (with `--machine both` sharing portions across `gpu1` and `local` without duplicates and continuing on the healthy machine if one stops), supports full `--dry-run` inspection, and NEVER auto-approves generated takes or keyframes.
- **`gen_08` & Path-Traversal Prohibition**:
  - `validate_episode_id` refuses `gen_08` / `gen08` (case-insensitive) and `..`, `/`, `\` across `import-director`, `import-v4`, direct APIs, and `--dry-run`.

## 3. Media, Approval, Undo, Concurrency & Picker Integrity

- **Append-Only Takes & Non-Destructive Assets**:
  - Imported, dropped, mock, and repaired media always allocate unique paths (`_imp_`, monotonic `next_take_seq` / `next_repair_seq` / `next_asset_seq`) and never overwrite original WAV/MP4/PNG files or existing `vcue_project.json`.
  - `v4-export` refuses overwriting workspace project assets or unreferenced files outside `exports/`, and preserves the prior output MP4 byte-for-byte on cancellation.
- **Never Auto-Approve Takes & Strict Final Master Gates**:
  - New, imported, and repaired takes never auto-approve (`shot.is_selected_approved()` requires `selected_take_id == approved_take_id`).
  - Repair candidate adoption requires hash-bound `before_checked && after_checked`, warning acknowledgement when seam verification fails, and on-disk SHA-256 verification.
  - `FinalMaster` export blocks mock provenance recursively (voice, BGM, bridge, and parent takes), unassigned/duplicate/overlapping/overflowing dialogue lines, and stale audio/video.
  - Fresh pipeline/imported video takes record `parent_take_id: None` so prior mock takes do not taint real replacements.
- **Undo/Redo & History Durability**:
  - Monotonic ID counters survive undo/redo so take/repair IDs and hash-bound seam reviews never collide or inherit across distinct video hashes.
  - Corrupt `vcue_history.json` is backed up before any save; project+history saves roll back `vcue_project.json` if history persistence fails.
  - Text-focus undo never reverts intervening approvals, tier promotions, or background job merges; `QualityTier::promote_up` never wraps down from `Highlight`.
- **Concurrent Edit Merge Safety**:
  - Background splice jobs execute detached (`run_repair_splice_detached`) without writing workspace JSON; `merge_detached_splice_result` applies only the repair/candidate delta on the main thread so concurrent user edits are preserved.
- **Workspace-First File Picker & Explicit Anchors**:
  - `scan_picker_files` prioritizes workspace subdirectories over crowded parent directories and excludes `sheets/` from keyframe lists.
  - Repair anchors and regen-to-cut keyframes require explicit user selection and never auto-pick character sheets.

## 4. Regression Ledger (R3-R7)

| Round | Key Regressions Closed | Exact Regression Tests |
| --- | --- | --- |
| R3 | Repair immutability & auto-fork on bounds/branch change; failed-seam warning gate; `in_frame` trim without preroll leak; explicit regen-to-cut keyframe; atomic project/history rollback | `v4_r3_audit::p0_1_repair_immutability_*`, `p0_2_seam_verification_warning_gate_*`, `p0_3_unapproved_shots_*`; `v4_r3_core_audit::p0_5_export_respects_take_in_frame_*`, `p0_6_fabricated_or_missing_regenerate_*`, `p2_save_v4_workspace_pair_rolls_back_*`; `audit_r3::a_branch_switch_gate..i_cancel_bg_ffmpeg_*` |
| R4 | Detached splice merge preserving concurrent edits; monotonic take/repair IDs & hash-bound seam reviews across undo; non-overwriting mock/import; cancel-safe export; corrupt history backup | `v4_r4_audit::p0_4_and_p2_monotonic_counters_*`, `p0_4_hash_bound_seam_reviews_*`; `v4_r4_core_audit::p0_2_mock_generation_never_overwrites_*`, `p0_3_import_v4_refuses_to_overwrite_*`, `p0_6_cancelled_reexport_preserves_*`, `p0_8_corrupt_history_backed_up_*`; `audit_r4::p1_no_lost_edit_during_bg_splice..p2_interrupted_job_recovery_*` |
| R5 | Recursive mock provenance blocking (voice/BGM/bridge/parent); unassigned line gate; `promote_up` no wrap-down; text-focus undo isolation; candidate SHA-256 check on adopt | `v4_r5_audit::p0_2_recursive_mock_provenance_*`, `p0_3_unassigned_line_ids_*`, `p1_5_quality_tier_promote_up_never_wraps_down`; `v4_r5_core_audit::p0_2_final_master_blocks_mock_*`, `p1_3_adopt_repair_candidate_verifies_*`; `audit_r5::a1_edits_during_job_preserved..b5_interrupted_job_note_*` |
| R6 | Export overwrite guard outside `exports/`; `parent_take_id: None` on fresh/imported takes; line timing overlap/overflow checks; `update_line_text` clearing stale `tts_text`; drop/re-drop preservation; `scan_picker_files` workspace priority | `v4_r6_core_audit::p0_2_export_overwrite_guard_*`, `p0_3_pipeline_video_generated_and_imported_*`, `p0_4_line_timing_validation_*`, `p0_5_update_line_text_safely_clears_*`, `p1_drop_redrop_preserves_*`; `audit_r6::c1_*..r6_file_picker_prioritizes_workspace_over_crowded_parent_dir` |
| R7 | Fail-closed local reserved GPU policy (`VCUE_RESERVED_GPUS` / `gpu_policy.json`); unconditional `:18191` loopback block across IPv4/IPv6/localhost aliases; `gen_08` refusal; xtask fast-gate & repo hygiene | `components/model/tests/contract.rs::vcue_reserved_gpus_*`; `components/job/tests/tiers_and_models.rs::p1_6_all_loopback_and_local_addresses_on_18191_*`, `p1_7_job_manager_live_gpu_double_lock_*`; `src/vcue-core/tests/gen09_import.rs`; `tools/xtask/tests/contract.rs::contract_test_runner_*` |
