# vcue-memguard 0.0.1

Pure memory guard decision logic for `vcue`. Zero external dependencies, no clock (milliseconds are passed in by the caller), no `/proc`, no threads, no display, and no `unsafe`.

## Contract

1. **Levels.** `Limits` defaults to `warn_mib = 80` and `limit_mib = 100` (1 MiB = 1024 KiB). `level(rss_kib)` returns `Level::Ok` below `warn_mib * 1024`, `Level::Orange` from `warn_mib * 1024` up to `limit_mib * 1024 - 1`, and `Level::Red` at or above `limit_mib * 1024`. `valid()` requires `warn_mib > 0 && warn_mib < limit_mib`.
2. **Machine level.** `machine_level(available_kib, total_kib)` returns `Level::Orange` strictly under 20 percent available, `Level::Red` strictly under 10 percent available, and `Level::Ok` when `total_kib == 0` or at/above 20 percent.
3. **Episodes.** `Episodes::ask` and `Episodes::warn_main` fire at most once per continuous `Level::Red` episode for a given task/session ID. Leaving `Level::Red` resets the episode; `forget` clears all state for that ID.
4. **Who closed it & resume queue.** `ClosedBy::{Person, Guard}`. `ResumeQueue` accepts only `ClosedBy::Guard` IDs (deduplicated) and yields them one at a time after `gap_ms` since the previous resume. `cancel` removes an ID taken over by the user.
5. **Loop guard.** `LoopGuard::allowed` returns `false` if the guard closed the same ID at least twice within 10 minutes (`600_000` ms).
6. **Idle predicate.** `Idle::ok` is `true` only when no job is running, no approval is pending, and the user is not typing.
7. **Stall & warnings.** `stalled(working, quiet_secs, stall_secs)` detects silent working tasks (`stall_secs == 0` disables). `warning_text` and `machine_warning_text` sanitize control characters and cap names at 40 characters.

## Budget

- Layer: `0` (pure)
- Memory budget: `<= 100 MiB` (component itself allocates negligible heap)
- Test runtime budget: `<= 15 s`
