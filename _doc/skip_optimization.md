# Skipped Optimizations

These optimizations were implemented in `rust`, benchmarked individually, and then **reverted** because they added complexity without measurably improving the 4000-token benchmark. The remaining bottlenecks lie elsewhere.

## 1. Layout Reuse in `touches_name` Branch

**Change:** In `SlotBackend::apply_edit()`, when the edit touches a name/fence line, reuse the already-built `layout` from the hot path instead of calling `text_const()` which rebuilds it.

**Why tried:** `apply_edit()` builds a `Layout` for `map_flat_to_slot()` and `touches_name` check. In the name-touch branch it called `text_const()` again, causing a second `build_layout()` call.

**Result:** 0% improvement on benchmark. The benchmark workload never hits the `touches_name` branch (all edits fall in block bodies). The optimization is correct but dead code for this workload.

**Reverted:** 2026-07-22

---

## 2. Cached `text_const()` String

**Change:** Added `cached_text_string: RefCell<Option<String>>` to `SlotBackend`. `text_const()` now builds the full document string once and caches it, invalidating on `reset()`, `drain_and_apply()`, `reconcile()`.

**Why tried:** `text_const()` is called by `text()`, `length()`, and `reconcile()`. Each call previously rebuilt the full layout text from segments.

**Result:** <1% improvement. In the benchmark, `text_const()` is only called once at the very end via `text()`. The caching cost (extra `RefCell` borrow + Option check) cancels the single build cost. Would help a workload that calls `text()` repeatedly between edits.

**Reverted:** 2026-07-22

---

## 3. Inline Transaction + `apply_merged_ops()` in `SyncPump::drain()`

**Change:** Replaced `model.transaction(|model| { for d in &merged { ... } })` closure with `model.apply_merged_ops(&merged)`, which inlines the loop without a closure.

**Why tried:** `drain()` allocates a `Vec<PumpOp>` and then a second `Vec` for `merged`. The closure also captures `applied` by mutable reference. Eliminating the closure reduces one allocation and one indirection.

**Result:** ~1% improvement, within noise. Rust release mode already inlines the tiny closure. The dominant cost in `drain()` is `model.append_content()` / `model.splice_content()` (HashMap lookup + GapBuffer splice), not the transaction wrapper.

**Reverted:** 2026-07-22

---

## What Actually Moved the Needle

| Optimization | Impact | Complexity |
|---|---|---|
| Cache `PieceTable::to_string()` (`RefCell`) | PieceTable 552ms → 0.70ms | Low |
| Remove `refresh_ranges()` from `apply_edit` hot path | Combined with cache above | Low |
| `VecDeque` for `SyncPump` queue | Minor (already fast) | Low |
| `HashMap` lookup in `assign_stable_ids` | Minor (5 blocks) | Low |
| Lazy slot text cache in JS (`_dirty` flag) | SyncPump 76ms → 3.2ms | Low |
| String-based GapBuffer in JS | SyncPump 3.2ms → 4.2ms wait... | Low |

**Takeaway:** Truly expensive operations in this workload are the full `build_layout()` call and `PieceTable::to_string()` treap walk. Everything else is amortized by the 4000-edit batch and not worth micro-optimizing until the workload changes.
