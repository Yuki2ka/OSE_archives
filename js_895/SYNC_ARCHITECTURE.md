# JavaScript 88 synchronization notes

`js_88` is copied from `js_78` and ports the Rust 88 message-first authority.
`ChatDocument.messages` owns the authored document; ChatML and the parser tree
are cached projections.

Each `MessageRecord` uses a UTF-16 `MessageBuffer`. It has a regular gap-buffer
path for arbitrary edits and a small append tail so streamed tokens at the end
stay on V8's cheap rope/string path. The public `MessageRecord.content` getter
remains compatible with existing UI and provider code; hot callers use
`contentLength` and `editMessageContent`.

Absolute edits inside cached message ranges bypass serialization and parsing.
Structural edits invalidate ranges and rebuild the view. Inter-message text and
the prologue are preserved. `SlotBackend` also fixes queue compaction so a
consumed SyncPump prefix is discarded instead of replayed.

## Run

```bash
node js_88/src/run-tests.mjs
node js_88/compare/benchmark_versions.mjs --quick
node js_88/compare/benchmark_versions.mjs --tokens 4000 --reps 5
```

The benchmark runs both versions, controls PieceTable/SyncPump, validates exact
serialized text, and stores JSON under `js_88/compare/benchmark_results/`.

The GUI stress button now follows Rust's compact `full-12 (scale 1)` scenario.
All three JS backends end with identical text, 6 messages, and 8 visible
completed blocks while using roughly half the previous streamed work.
