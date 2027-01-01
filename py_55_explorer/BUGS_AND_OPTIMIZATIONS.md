# Bugs and Optimizations Plan — py_55

> Consolidated from codebase analysis and Q36 suggestions.
> Each item has a severity, location, description, and fix.

---

## 🔴 Critical Bugs

### 1. Slot `splice()` reads stale cache when `_dirty=True`

**File:** `src/slot.py`, lines 44-53

When `_dirty=True`, `self.cache` does not reflect the current state of `self.buf`.
The `splice` method reads from the stale cache for length calculation, clamping,
and string slicing, producing **incorrect results**.

**Root cause:** `splice()` never syncs the cache from the GapBuffer before reading it.
The `_dirty` flag is set by `set_text()` but never checked in `splice()`.

**Fix:** Add cache sync at the start of `splice()`:

```python
def splice(self, off: int, del_c: int, ins: str) -> None:
    if self._dirty:
        self.cache = str(self.buf)
        self._dirty = False
    ...
```

---

## 🟡 Medium Bugs

### 2. PositionShiftIndex crashes before `reset()` is called

**File:** `src/position_shift_index.py`

`add_suffix()` and `at()` access `self.tree` which is initialized to only 2 elements.
Any call with a non-zero index before `reset()` causes an `IndexError`.
The guard `if index >= self.size` only helps when `size=0`, but any partial setup
will crash.

**Fix:** Add bounds checks in each method:

```python
def add_suffix(self, index: int, delta: int) -> None:
    if delta == 0 or index >= self.size or not self.tree:
        return
    ...

def at(self, index: int) -> int:
    if not self.tree or index >= self.size:
        return 0
    ...
```

### 3. SlotModel methods raise `KeyError` for missing slots

**File:** `src/slot_model.py`, lines 80-102

`set_content()`, `splice_content()`, `append_content()`, and `set_name()` all
access `self.slots[id]` without checking if the slot exists. Unlike `remove_slot()`
which guards with `if id not in self.slots`, these methods throw unhandled `KeyError`
for stale/deleted slot IDs.

**Fix:** Add guard clauses consistent with `remove_slot()`:

```python
def set_content(self, id: str, text: str, ...) -> None:
    s = self.slots.get(id)
    if s is None:
        return
    ...
```

### 4. JSLikeExtractor Mode B — duplicate regex substitution

**File:** `src/signature_extractor.py`, lines 98-99

```python
sig = re.sub(r"\{[^}]*\}", "", sig)
sig = re.sub(r"\{[^}]*\}", "", sig)  # Identical — runs twice!
```

The same substitution is applied twice consecutively. The second pass is a complete
no-op since the first already removed all non-nested brace blocks. Wastes CPU cycles.

**Fix:** Remove the duplicate line.

### 5. JSLikeExtractor Mode A — brace/paren counting broken by strings

**File:** `src/signature_extractor.py`, lines 142-143

```python
brace_count += stripped.count("{") - stripped.count("}")
paren_count += stripped.count("(") - stripped.count(")")
```

Counts braces/parens inside string literals, causing the state machine to incorrectly
think it entered a block body and accumulate lines into the signature until it finds
a matching `}` elsewhere.

**Fix:** Strip string literals before counting, or use a simple string-aware counter.

### 6. CLikeExtractor pattern matches across newlines

**File:** `src/signature_extractor.py`, line 203

The base `extract()` method compiles with `re.DOTALL`, so `.` matches newlines.
The `.*?` can span multiple lines, causing a single "match" to consume an entire
method body and produce garbage signatures.

**Fix:** Remove `re.DOTALL` from the base compile, or use `[^\\n]*?` instead of `.*?`
in patterns that should not cross line boundaries.

### 7. RustExtractor — `{[^}]*}` doesn't handle nested braces

**File:** `src/signature_extractor.py`, line 233

`[^}]*` stops at the first `}`, failing on nested braces like:

```rust
pub struct Foo { bar: Vec<HashMap<String, i32>> }
```

The inner `}` in `HashMap<...>` terminates the match early.

**Fix:** Use a brace-depth-aware removal instead of a single regex, or skip brace
removal entirely for Rust (the `clean_signature` method already strips `{}` blocks
with `re.sub(r"\s*\{[^}]*\}\s*", " ", sig)` which has the same problem).

### 8. `chatml_parser.py` uses SHA-1 for body digest

**File:** `src/chatml_parser.py`, line 103

```python
digest = hashlib.sha1(body.encode("utf-8")).hexdigest()
```

SHA-1 is cryptographically broken and should not be used for content identification.
SHA-256 is used consistently elsewhere in the codebase (e.g., `OriginalsStore.digest`,
`FileSystemRegistry.digest`, `ImageCodec._remote_cache`).

**Fix:** Replace `hashlib.sha1` with `hashlib.sha256`.

### 9. SlotModel transaction events lost on exception

**File:** `src/slot_model.py`, lines 29-36

If `fn(self)` raises an exception inside `transaction()`, the accumulated `tx_events`
are silently discarded. The caller has no way to know which events were generated
before the failure. Depending on semantics, this may be intentional (abort) or a bug
(partial state mutation without notification).

**Fix:** Either re-raise after flushing events, or document the abort semantics clearly.

### 10. SlotModel `ordered()` silently skips missing slots

**File:** `src/slot_model.py`, line 61

```python
return [self.slots[id] for id in self.order if id in self.slots]
```

If a slot is deleted but its ID remains in `self.order` (a bug elsewhere), this
silently drops it rather than raising. This masks ordering bugs.

**Fix:** Consider adding a debug-mode assertion or logging when a slot ID in `order`
is not found in `slots`.

---

## 🟢 Low Bugs

### 11. PieceTable treap is non-deterministic

**File:** `src/piece_table.py`, line 17

```python
self.priority = priority if priority is not None else random.random()
```

Without a fixed seed, the treap produces different tree shapes on each run. This makes
tests non-deterministic and debugging difficult. The `random` module is imported but
never seeded.

**Fix:** Either seed the RNG for test reproducibility, or use a deterministic priority
scheme (e.g., based on node position).

### 12. `GapBuffer.move_gap` is a no-op

**File:** `src/gap_buffer.py`, line 13

```python
def move_gap(self, _pos: int) -> None:
    pass
```

The `GapBuffer` class is used by `Slot` as its editing backend, but `move_gap` does
nothing. A gap buffer's core purpose is to make cursor movement and local edits O(1)
by keeping a gap at the cursor position. Without a working `move_gap`, every edit via
`splice` falls back to O(n) string slicing regardless of cursor position.

**Fix:** Implement gap movement by shifting the gap to the target position, or remove
the method if the gap buffer is not intended to support cursor-based editing.

### 13. `SlotBackend.apply_edit` has a confusing dual signature

**File:** `src/slot_backend.py`, line 273

```python
def apply_edit(self, start_or_edit, end=None, inserted: str = "") -> dict[str, Any]:
```

The method accepts either a dict (matching the `PieceBackend` API) or positional args.
When called with positional args and `end=None`, it defaults `end=start`, which is a
delete operation at a single position. This is error-prone and makes the API unclear.

**Fix:** Unify the signature to accept only a dict, matching `PieceBackend.apply_edit`.

### 14. `SlotBackend._map_flat_to_slot` fallback uses first slot for cross-slot edits

**File:** `src/slot_backend.py`, line 310

When an edit spans two different slots (cross-slot), `_map_flat_to_slot` returns `None`,
and the fallback uses `self.model.order[0]` as the target slot. This is likely incorrect
— the edit should either be rejected or trigger a full reconciliation.

**Fix:** When `_map_flat_to_slot` returns `None` for a cross-slot edit, trigger a full
`reconcile()` instead of silently applying to the first slot.

### 15. `FileSystemRegistry._load` validates every binding path, which can fail the entire load

**File:** `src/file_system_registry.py`, line 1723

During load, every binding's path is validated via `resolve_path`, which raises
`FileBindingError` for missing external files, causing the entire registry load to fail.
This should be more lenient during load — missing external files should be allowed
since they may be created later.

**Fix:** Catch `FileBindingError` during load and mark the binding as inactive or
skip validation for external paths that don't yet exist.

---

## ⚡ Optimizations

### O1. Slot should not maintain a redundant `cache` string

**File:** `src/slot.py`

The `Slot` class maintains both a `GapBuffer` (`self.buf`) and a plain string
(`self.cache`). Every `splice` call updates both, and the `text` property reads
from `self.cache` when not dirty. This means every edit does double work: updating
the gap buffer AND creating a new string via O(n) slicing. The `GapBuffer` is
supposed to provide efficient editing, but the cache defeats its purpose.

**Fix:** Make the cache lazy — only materialize from the GapBuffer when `text` is
accessed and `_dirty=True`. Do not update `self.cache` in `splice()` or `set_text()`;
set `_dirty=True` instead and let the `text` property handle the sync.

### O2. GapBuffer `splice()` creates a new string via slicing

**File:** `src/gap_buffer.py`, line 19

```python
self.text = self.text[:pos] + insert + self.text[pos + delete_count:]
```

A proper gap buffer should maintain the gap in-place and only move the gap boundaries.
The current implementation creates a new string on every splice, making it O(n) instead
of O(1) for local edits.

**Fix:** Implement a proper gap buffer that maintains the gap in-place:
- Store text as a list of characters with a gap region
- `move_gap(pos)` shifts the gap to the target position
- `splice(pos, del_c, ins)` fills the gap with insert text and expands the gap

### O3. SyncPump.drain queue compaction creates a new list

**File:** `src/sync_pump.py`, line 119

```python
if self.head > 128 and self.head > len(self.queue) / 2:
    self.queue = self.queue[self.head:]
    self.head = 0
```

This creates a new list via slicing, which is O(n). A `collections.deque` or ring
buffer would make compaction O(1).

**Fix:** Use `collections.deque` for the queue, or implement a ring buffer with
head/tail pointers.

### O4. ProjectionManager._block linear scan should use a dictionary

**File:** `src/projection_manager.py`, line 3276

Every call to `_block(block_id)` iterates through all blocks from `self.backend.scan()`.
This is O(blocks) per call and is called frequently (e.g., in `_materialize_current`,
`_replace_body`, `_recover_state`). A block ID lookup dictionary would make this O(1).

**Fix:** Maintain a `Dict[str, Any]` mapping block IDs to block objects, updated on
each `scan()` call.

### O5. ExplorerEngine._backend_block_id linear scan should use a reverse index

**File:** `src/explorer_engine.py`, line 1158

Iterates through all blocks to find one matching a display path. A reverse index from
display path to block would make this O(1).

**Fix:** Build a `Dict[str, str]` mapping display path to block ID on each `scan()`.

### O6. PieceTable should coalesce adjacent pieces from the same source

**File:** `src/piece_table.py`

After `replace()`, adjacent pieces from the same source with contiguous ranges are not
merged. Over many edits, the tree grows unnecessarily large. A periodic compaction pass
that merges adjacent pieces from the same source chunk would reduce node count.

**Fix:** Add a `_coalesce()` method that merges adjacent pieces with the same `(source,
chunk)` and contiguous ranges. Call it during `_invalidate()` or `to_string()`.

### O7. SyncPump._apply should batch model.emit calls

**File:** `src/sync_pump.py`, line 126

Each applied operation emits a separate `model.emit` call, which increments `doc_revision`
and flushes events. Batching the emit for all operations in a drain would reduce event
overhead.

**Fix:** Collect all events during `_apply()` and emit them in a single batch after all
operations are applied.

### O8. SlotModel.emit should batch doc_revision increments during transactions

**File:** `src/slot_model.py`, line 63

Every `emit` call increments `doc_revision`. During a transaction, multiple emits should
batch the revision increment to avoid unnecessary cache invalidation in `SlotBackend.text()`.

**Fix:** Only increment `doc_revision` once per transaction, not per emit.

### O9. PieceTable.slice recursive traversal could overflow for deep trees

**File:** `src/piece_table.py`, line 92

The recursive `visit` function could cause a stack overflow for very deep piece table
trees. An iterative approach using an explicit stack would be safer.

**Fix:** Convert the recursive `visit` to an iterative traversal using a stack.

### O10. SignatureExtractor regex compiled per-call

**File:** `src/signature_extractor.py`, line 41

```python
pattern = re.compile("|".join(patterns), re.MULTILINE | re.DOTALL)
```

Compiled on every `extract()` call. Precompile these patterns as class attributes or
module-level constants.

**Fix:** Move pattern compilation to class-level or module-level constants.

### O11. SlotModel.remove_slot() O(n) list recreation

**File:** `src/slot_model.py`, line 77

```python
self.order = [x for x in self.order if x != id]
```

Creates an entirely new list on every removal. For large slot counts, use index-based
deletion:

```python
try:
    idx = self.order.index(id)
    self.order.pop(idx)
except ValueError:
    pass
```

### O12. GapBuffer — no maximum gap size limit

**File:** `src/gap_buffer.py`

Repeated insertions grow the gap without bound. A large gap wastes memory proportional
to its size. Consider shrinking the gap periodically (e.g., when it exceeds some
multiple of the buffer content).

### O13. SlotBackend.reconcile does full document re-parse on every call

**File:** `src/slot_backend.py`, line 307

Every reconciliation parses the entire document text from scratch. For large documents,
incremental parsing would be more efficient.

### O14. OriginalsStore.set calls self.get(block_id) redundantly after setting

**File:** `src/originals_store.py`, line 2019

The entry was just set, so fetching it back creates an unnecessary deep copy. The
method should return the entry directly.

### O15. ImageCodec._remote_cache stores both original and final URLs after redirects

**File:** `src/projections.py`, line 2752

After a redirect, both the original URL and the final URL are cached. While correct,
this could lead to cache bloat if many redirects occur. Consider limiting the cache
size or only caching the final URL.

### O16. text_utils.py reduce(math.gcd, space_counts) could be a simple loop

**File:** `src/text_utils.py`, line 63

While functionally correct, `reduce(math.gcd, space_counts)` is less readable than an
explicit loop for computing GCD of a list. A simple loop would be clearer.

---

## Summary Table

| Severity | Count | Key Issues |
|----------|-------|------------|
| 🔴 Critical | 1 | Slot `splice()` reads stale cache |
| 🟡 Medium | 9 | PositionShiftIndex pre-reset crash, KeyError in SlotModel, duplicate regex, string-in-brace counting, cross-line regex, nested brace handling, SHA-1 digest, transaction event loss, silent slot skip |
| 🟢 Low | 5 | Non-deterministic treap, no-op move_gap, dual apply_edit signature, cross-slot fallback, registry load failure |
| ⚡ Optimization | 16 | O(n) list rebuild, unbounded gap growth, no piece merging, per-call regex compile, double materialization, linear scans, etc. |

The most impactful fix is the **Slot `splice()` stale cache bug** — it can silently
produce incorrect text content. The **PositionShiftIndex pre-reset crash** and the
**SlotModel KeyError** issues are also important for robustness.
