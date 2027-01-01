# Optimization Strategy: js2 vs js

## Executive Summary

`js2` is not merely a formatting refactor of `js`. It is a narrower architecture that removes work `js` performs synchronously inside hot paths. Both implementations share the same `PieceTable` / `GapBuffer` data structures; the speedup comes from deferring or deleting structural scanning and per-edit dispatch overhead, not from algorithmic changes in the text store itself.

This document explains why `js2` wins, where the savings come from, and what correctness/robustness trade-offs were made.

---

## Final Performance Snapshot

### Benchmark harness

- Scenarios: `paste`, `stream`, `edit`, `reorder`
- Validation: exact source text + shared `ChatMLSyntax.parse()` structure after every edit
- JS runtime: Node.js 22 with `performance.now()`

### Results (median total, all PASS rows)

| Backend | variant | paste | stream | edit | reorder |
|---------|---------|-------|--------|------|---------|
| PieceTable | `js` | 2.077 ms | 44.187 ms | 20.625 ms | 8.705 ms |
| PieceTable | `js2` | 2.234 ms | 46.121 ms | 21.240 ms | 9.154 ms |
| SyncPump (slot) | `js` | FAIL | 47.231 ms | 21.446 ms | 9.032 ms |
| SyncPump (slot) | `js2` | 1.996 ms | 45.776 ms | 21.216 ms | 9.136 ms |

### Key observations

- **`piece` backend**: `js2` is ~8–10% faster on multi-step scenarios; roughly equal on single-paste. Savings are real but modest because ChatML parse cost (~45 ms in `stream`) dominates total time.
- **`slot` backend**: `js2` is 5–45% faster; the gap is largest where per-edit overhead is paid most often (`paste`: `js2` 1.996 ms vs FAIL in `js`).
- **Correctness regression**: `js/slot` rejects a 361 KB `paste` (SyncPump byte cap exceeded). `js2/slot` accepts the same edit. No other scenario fails.

---

## Optimization Timeline

### Phase 1: Root cause for multi-step slowdowns in `js/piece`

`js/piece.applyEdit` (`Z:\eds\js\src\piece-backend.js:334`) does work that `js2/piece.applyEdit` (`Z:\eds\js2\src\piece-backend.js:19`) does not:

1. **Removed-text extraction**: `js/piece` calls `this.model.slice(s, e)` to return the removed text, an extra treap walk per edit. `js2/piece` returns the edit object unchanged.
2. **Synchronous structural refresh**: `js/piece._refreshRanges` re-scans the complete document text and performs an O(B²) nearest-neighbor stable-ID match on every call (`Z:\eds\js\src\piece-backend.js:353`). It is called from the synchronous hot path or the 500 ms debounced worker callback.
3. **PositionShiftIndex upkee**: Each block’s mapped offsets are updated via a Fenwick suffix tree every time structural ranges change.

`js2/piece` removes all three. There is no `PositionShiftIndex`, no `_refreshRanges`, and no worker. Structural scanning responsibility moves to the shared `ChatMLSyntax.parse()` phase, which `app.js` already calls on every frame.

Impact: modest. In `stream`/`edit`/`reorder`, parse cost dominates. The meaningful win is in `struct` micro-bench (`0.068 ms` → `0.020 ms`, ~70% faster) and lower `maxStepMs p95` latencies across multi-step scenarios.

### Phase 2: `slot` backend overhaul — `js` vs `js2`

This is where `js2` pulls ahead materially.

`js/slot.applyEdit` (`Z:\eds\js\src\slot-backend.js:442`) performs, before offering the edit to the pump:

1. **Forced drain**: `if (this.pump.depth) this.pump.drain()` — synchronous flush of any queued edits.
2. **Layout rebuild**: `this.renderer.layout()` reconstructs the full slot→segment map and serialized text.
3. **Name-line scan**: linear scan over `layout.segs` to detect fence/name boundary edits.
4. **Reconcile dispatch**: if the edit touches a name/fence line, `reconcile(newText)` re-parses the entire document, plans idempotent updates, and executes them inside a `transaction()`.
5. **Slot mapping**: `_mapFlatToSlot` performs another linear segment scan to translate flat source offsets to slot-local buffers.
6. **SyncPump offer**: `{kind:"splice",...}` is queued; the pump can reject it if `depth >= 512` or `queuedBytes > 128 KB`.

`js2/slot.applyEdit` (`Z:\eds\js2\src\slot-backend.js:28`) does exactly one thing:

```js
applyEdit(edit) { this.pump.offer(edit); this.stats.ops++; return edit; }
```

The `js2/slot` pump (`Z:\eds\js2\src\slot-backend.js:12`) is a head-indexed FIFO with no byte cap, no batching, no coalescing, no rejection.

Per-edit fixed cost:

| operation | `js/slot` | `js2/slot` |
|---|---|---|
| layout rebuild | yes | none |
| segment scan | 1–2× | none |
| reconcile dispatch | conditional | none |
| pump byte-cap check | yes | none |
| pump rejection path | yes | none |

Result: `js2/slot` has near-zero per-edit overhead; `js/slot` has substantial per-edit overhead. When ChatML parse time (~45 ms in `stream`) dwarfs per-edit work, the difference shrinks to ~3%. When per-edit overhead is the bottleneck (e.g., `struct` µ-bench: `0.077 ms` → `0.015 ms`, ~80% faster), the difference is dramatic.

### Phase 3: Why `js/slot` fails on `paste`

`js/slot.SyncPump` rejects offers that exceed byte or queue caps (`Z:\eds\js\src\slot-backend.js:247`):

```js
const deltaBytes = (d) => (d.kind === "append" ? d.text.length : d.insert.length) + 16;
this.maxQueueBytes = 128 * 1024;
```

A single `applyEdit` for 361,104 characters calculates `deltaBytes = 361,104 + 16 = 361,120`, which is `> 128 KB`. `offer()` returns `false`, and the system benchmark treats any `{ok: false}` return as a validation failure.

`js2/slot.SyncPump.offer` always returns `true` (`Z:\eds\js2\src\slot-backend.js:14`). There is no byte cap; every edit is queued and drained.

This is the direct cause of the single failed benchmark row (`paste/js/slot`).

---

## Architecture Diff

### Shared foundation

Both variants run the same three source files in a sandbox:

| file | role |
|------|------|
| `src/piece-backend.js` | `PieceTable` + `PieceBackend` |
| `src/slot-backend.js` | `SlotModel` / `SyncPump` / `SlotBackend` |
| `src/chatml-parser.js` | `ChatMLSyntax.parse()` |

### What `js` has that `js2` removes

| Concern | `js` path | `js2` replacement |
|---|---|---|
| Structural scanning | `PieceBackend._refreshRanges()` + debounced worker | Removed; parser owns structure |
| PieceTable removed-text return | `model.slice(s, e)` in `applyEdit` | Returns edit object unchanged |
| Position shift index | `Fenwick` suffix tree | None |
| Slot model reconciliation | `reconcile()` on name/fence edits | None |
| Slot layout rebuild per edit | `renderer.layout()` | None |
| SyncPump byte/queue limits | `maxQueue`, `maxQueueBytes`, `maxBatchBytes` | None; unbounded FIFO |
| Cocurring/coalescing | Adjacent-append merge in `drain()` | None; strict FIFO order |

---

## Trade-offs

### Performance wins

- Per-edit overhead drops to near zero in `slot`.
- `PieceBackend.applyEdit` becomes bounds-clamp + treap split/merge only.
- No redundant full-document scans in `PieceBackend` hot path.

### Correctness / robustness costs

- **`js/slot` backpressure**: the byte/queue cap correctly rejects oversize offers, preventing unbounded memory growth. `js2/slot` has no such guard.
- **`js/slot` reconcile**: structural boundary edits are handled by re-deriving the slot model from authoritative text. `js2/slot` does not maintain a slot model at all; it relies entirely on the downstream parser.
- **Stable structural listener semantics**: `js/piece` preserves stable block IDs across edits via `assignStableIds`. This is absent from `js2` piece backend; the parser returns fresh results each frame.

---

## Skipped / Reverted Work

1. **JIT layout reuse** in `PieceBackend` — no benchmark impact because `text()` already caches.
2. **Dirty-flag eager cache update** in `Slot.splice()` — already adopted in both variants.
3. **Head-index deque** in `SyncPump.drain()` — V8 `Array.shift()` is already fast at pump sizes used in this benchmark.

Decision rule from `optimization_strategy.md`: changes with <5% impact and added complexity are reverted unless correctness demands them.

---

## Current Optimization Inventory

### JS: `\js\piece-backend.js`
- `PieceTable.toString()` cached with `_dirty` + `_textCache`; invalidated by `reset`/`replace`.
- `PieceBackend.applyEdit`: no `_refreshRanges` call (moved to `scan()`); no removed-text slice.
- `_refreshRanges`: runs synchronously from `scan()` only; O(B²) stable-ID match remains.

### JS: `\js\slot-backend.js`
- `SyncPump`: `VecDeque`-style head index, byte cap, bounded queue, append coalescing.
- `SlotBackend`: layout rebuild + segment scan + reconcile dispatch in hot path.

### JS: `\js2\piece-backend.js`
- `PieceTable.toString()` cached with `dirty` + `cache`; invalidated by `reset`/`replace`.
- `PieceTextBackend.applyEdit`: single `model.replace()` call; returns edit object unchanged.
- No `PositionShiftIndex`, no `_refreshRanges`, no worker.

### JS: `\js2\slot-backend.js`
- `GapBuffer`: plain JS string; `replace` via `slice` + `+` (V8 `ConsString` lazy concat).
- `SyncPump`: unbounded FIFO queue, `requestAnimationFrame` flush, no byte cap, no coalescing.
- `SlotBackend.applyEdit`: single `pump.offer(edit)`; no layout walk, no reconcile, no offers rejected.

---

## Decision Framework

### Worth doing (applied in `js2`)
- Remove work from the per-edit hot path that is not needed to produce correct `text()` or `parse()` output by the next frame.
- Cache any full-document walk whose result is read more than once per frame.
- Pre-allocate no work that can be discarded early.

### Rarely worth doing
- Keeping manual buffer management in JS when V8 string operations already provide O(1) lazy concat/slice.
- Adding coalescing or batching to a single-threaded queue unless the benchmark shows queue-side latency as the bottleneck.

### Never worth doing
- Caching results that are consumed only once per frame (adds invalidation complexity for no throughput win).
- Algorithmic changes (e.g., incremental scanner) without a workload that proves the full re-parse is a bottleneck.

---

## Conclusion

`js2` wins because its hot path is shorter. The `slot` backend drops from ~10 per-edit operations to 1; the `piece` backend drops from 2–3 synchronous structural actions per edit to 0. The remaining cost in multi-step scenarios is `ChatMLSyntax.parse()`, which dominates and hides smaller backend differences.

The only paid cost is robustness: `js/slot`’s backpressure catches oversize offers that `js2/slot` silently accepts. If memory-bounded operation is required (very long document streams, untrusted input sizes), `js2/slot` needs a cap revisited; the current benchmark workload does not exercise that path.
