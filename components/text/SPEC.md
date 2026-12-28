# vcue-text 0.0.1

Genesis v3 / KRV / WEB canonical scripture alignment, explicit footnote stripping, 3-rule `tts_text` validation, and Era 1 vocabulary lint for `vcue`.

## Contract

1. **Bible JSON loader.** Loads local KRV/WEB JSON books and chapters cleanly without external regex dependencies.
2. **Explicit footnote stripping.** `strip_verse_footnotes` strips ONLY markers and exact footnote text explicitly declared in `FootnotesConfig` by `(book, chapter, verse, marker, text, position)`. Unlisted verses lose 0 characters. `scan_remaining_markers` reports any unstripped standalone `\d+\)` markers across a chapter range.
3. **3-rule `tts_text` check.** `apply_tts_changes` permits only `comma`, `spacing` (preserving all non-whitespace characters), and `pronounce` (exact match in `PronounceConfig`), each with a non-empty `why`. Applying `tts_changes` to `text` must equal `tts_text` character-for-character.
4. **Era 1 & positive prompt lint.** `check_era1_text` forbids anachronistic Era 1 terms (`초가`, `thatch`, `저고리`, `유리`, `철물`, `기와`, `유목 천막`, etc.) while allowing `reed-covered pit house` and `reed roof`, and rejects negative phrasing in positive prompts when enabled.
5. **Canon story validation.** `check_story` verifies character-by-character KRV alignment, non-decreasing verse order, WEB alignment with declared overrides (e.g., `the LORD` -> `Yahweh`), `god` voice restriction to direct speech, `subtitle_only` reasons, `[각색]` tags on adapted lines, Era 1 lint, and zero U+00B7 middle dots.

## Budget

- Layer: `0`
- Memory budget: `<= 100 MiB`
- Test runtime budget: `<= 15 s`
