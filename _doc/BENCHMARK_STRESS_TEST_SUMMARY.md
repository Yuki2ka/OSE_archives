# Stress Test / Integration Benchmark — Summary

## What was implemented

Added a new **"Stress Test"** workload option to the System Benchmark panel in `index.html` and `app.js`.

### Three-phase workload

| Phase | Operation | Tests |
|-------|-----------|-------|
| **Phase 1** | LLM-style character stream into the **source editor** (left pane), including ```` ``` ```` code fences that create block cards on the right | textarea projection, scanner, block-card re-render, rAF pacing |
| **Phase 2** | Type additional text into each **block textarea** (right pane) | block→source sync, per-block edit pipeline, caret management |
| **Phase 3** | Delete ranges from selected block bodies | deletion correctness, backpressure handling, offset tracking |

### Correctness verification

After all phases complete, the test compares:
- Full document text against expected (character-by-character)
- Per-block body content against expected
- Block count against expected

### Performance metrics per phase

- Wall time (ms)
- Frame count
- Median / p95 / max frame duration
- Janky frames (>16.7 ms)
- Total wall time

### Backend comparison

Both backends are run back-to-back (PieceTable → SyncPump) with identical workload, producing a direct speed ratio and correctness comparison.

### Interactive controls

- **Scale multiplier (1–5)**: Controls number of blocks and content size
- **Chars per token**: How many characters to stream per rAF frame

### Files modified

| File | Change |
|------|--------|
| `js/index.html` | Added `"stress"` option to workload `<select>` |
| `js/js/app.js` | Added `buildStressContent()`, `runStressTestSystem()`, `buildExpectedBlockBodies()`, `formatStressResult()`; updated `sysRun` handler and label updater |
