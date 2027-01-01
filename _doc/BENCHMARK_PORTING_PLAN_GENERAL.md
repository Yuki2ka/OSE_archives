# Porting Plan: Stress Test / Integration Benchmark → Python & Rust

## Overview

The JS Stress Test (`runStressTestSystem` in `app.js`) exercises the **full frontend pipeline**: DOM textarea → `applyProgrammaticText` → `backend.applyEdit` → projection sync → block-card rendering. Python and Rust ports need to replicate the same **three-phase workload** and **correctness verification** at their respective abstraction levels.

---

## 1. Common Pattern (all languages)

```
Phase 1:  stream text chars → source editor (include ``` fences)
Phase 2:  append text → each block's body
Phase 3:  delete ranges → selected block bodies
Verify:   final full text == expected  AND  block bodies == expected
```

The workload is defined by `buildStressContent(scale)` which returns four things:
- `phase1` — initial text to stream (with fences)
- `blockEdits[]` — text to append per-block in Phase 2
- `deletes[]` — `[start, end]` relative to each block body, or `null`
- `expected` — final full text after all phases

---

## 2. Python Port

**File:** `py/bench/run.py` (existing CLI benchmark) and/or new `py/bench/stress_test.py`

### Approach A (CLI backend-only, no GUI)

Since Python doesn't have a browser GUI, port the **backend logic** plus a **synthetic frontend shim**.

#### Steps

1. **Create `build_stress_content(scale)`** in Python:
   - Copy the same template expansion logic from `buildStressContent`.
   - Return a `StressContent` namedtuple with `phase1`, `block_edits`, `deletes`, `expected`, and `expected_bodies()`.

2. **Create `run_stress_test(backend, content, per_token=3)`**:
   - `backend.reset("")`
   - **Phase 1:** Split `content.phase1` into chunks of `per_token` chars. For each chunk, call `backend.apply_edit(start=current_len, end=current_len, inserted=chunk)`. Re-read `backend.text().length` for next position (it shifts). Measure wall time & per-chunk timing.
   - **Phase 2:** After Phase 1, call `backend.scan()` to get block list. For each block, call `backend.apply_edit(start=block.body_end, end=block.body_end, inserted=content.block_edits[i])`.
   - **Phase 3:** For each non-null delete, call `backend.apply_edit(start=block.body_start + del[0], end=block.body_start + del[1], inserted="")`.
   - **Verify:** Compare `backend.text()` against `content.expected` character by character. Compare each block body against `content.expected_bodies()[i]`.

3. **Add CLI entry point** in `run.py`:
   ```python
   python run.py --stress --scale 2 --per-token 5
   ```
   Runs on both backends (PieceTable, SlotModel+SyncPump), prints formatted results table with phase timing and pass/fail.

4. **Shim `perf_counter` timing** for each operation (no rAF needed in CLI).

5. **Add `format_stress_result()`** similar to JS `formatStressResult`.

### Approach B (GUI test via Playwright/Selenium)

For actual GUI testing:
- Launch the Python GUI (Tkinter/PyQt — see `py/gui.py`)
- Use `playwright` (or `pyautogui` / `pynput`) to drive text input
- Measure frame times via `<canvas>` or widget hooks
- Verify text content via widget getters

**This is much more complex** — Approach A is recommended first.

---

## 3. Rust Port

**Files:** `rust/core/src/bin/benchmark.rs` (existing binary) + new module

### Approach (CLI, no GUI)

1. **Create `build_stress_content(scale: u32)`** in a new module `rust/core/src/stress.rs`:
   - Reproduce the exact same template logic (Python review, JS review, Rust review with scale repeats).
   - Return a `StressContent` struct.

2. **Create `run_stress_test(backend: &mut dyn SyncBackend, content: &StressContent, per_token: usize)`**:
   - Same three-phase structure as JS.
   - **Phase 1:** Stream chunks via `backend.apply_edit(...)`, track frame times via `std::time::Instant`.
   - **Phase 2:** Scan blocks, append edits per-block.
   - **Phase 3:** Apply delete edits at known offsets.
   - **Verify:** Compare `backend.text()` vs `content.expected` using `std::cmp::min` loop + block body extraction.

3. **Add to `benchmark.rs`** CLI:
   ```rust
   cargo run --bin benchmark -- --stress --scale 2 --per-token 5
   ```

4. **Format output** as aligned columns with phase breakdown and pass/fail.

### Note on SyncBackend trait
Both `PieceBackend` and `SlotBackend` in Rust already implement `apply_edit`, `text()`, `scan()`. The stress test only needs this interface — same contract as JS.

---

## 4. Key Porting Details

### Shared across all ports

| JS | Python | Rust | Notes |
|----|--------|------|-------|
| `buildStressContent(scale)` | `build_stress_content(scale)` | `StressContent::build(scale)` | Exact same template; scale=1 → 3 blocks, scale=n → 3×n blocks |
| `blockEdits[i]` | `block_edits[i]` | `block_edits[i]` | Per-block append strings|
| `deletes[i]` = `[start, end]` or `null` | `deletes[i]` = `(start, end)` or `None` | `deletes[i]`: `Option<(usize,usize)>` | Positions relative to block body |
| `expected` (full final text) | `content.expected` | `content.expected` | Computed at build time |
| `nextFrame()` + rAF | `time.sleep(1/60)` or just loop | `std::thread::sleep(...)` or just loop | In CLI mode, skip real frame pacing; use synthetic timing |
| `applyProgrammaticText` + DOM | Direct `backend.apply_edit` | Direct `backend.apply_edit` | No DOM in CLI mode |
| `formatStressResult` + `<span>` CSS | f-string with ANSI colors | `format!()` with terminal colors / `termcolor` crate | Use green ✓ / red ✗ |

### Phase 1 offset tracking (critical!)

In JS, each chunk is inserted at `sourceEditor.value.length`. In CLI mode, the equivalent is `backend.text().length`. **But** the backend text grows after each `apply_edit`, so the insertion point for the next chunk is simply `backend.text().length` before the edit.

**Correct approach:**
```python
pos = len(backend.text())  # current end position
for chunk in chunks:
    backend.apply_edit(start=pos, end=pos, inserted=chunk)
    pos = len(backend.text())  # re-read after edit
```

### Correctness verification

The `expected` text is built once at startup. After all three phases:
1. Compare full text: `backend.text() == content.expected`
2. Compare per-block bodies: for each block at index `i`:
   ```python
   block = backend.scan()[i]
   actual_body = backend.text()[block.body_start:block.body_end]
   expected_body = content.expected_bodies[i]  # pre-computed
   ```

The `expected_bodies` array must be computed by the same algorithm as `buildExpectedBlockBodies` in JS:
- Parse Phase 1 text (find ``` fences)
- Apply Phase 2 appends and Phase 3 deletions

---

## 5. Pitfalls from JS Implementation (must avoid!)

These are the real bugs we encountered and fixed while getting the Stress Test to pass correctly. Every port will hit the same issues.

### 5.1 `bodyEnd` off-by-one — trailing newline mismatch

**Problem:** `scanStructure()` (PieceBackend) strips the trailing `\n` from each block body, setting `bodyEnd` to `closeFenceLineStart - 1`. The expected-text builder in `buildStressContent` was setting `bodyEnd` **after** the `\n` (i.e., `expected.length` right before the `\`\`\`` line). This caused every Phase 2 edit to land 1 character off, corrupting all block boundaries.

**Fix:** In the expected builder, use `bodyEnd = max(bodyStart, expected.length - 1)` — strip the trailing `\n` to match the backends' scanner.

**Ported code must:** Verify that both backends' `scan()` reports the same `bodyEnd` as what `scanStructure()` computes. If a backend **includes** the trailing `\n` in `bodyEnd`, the expected builder should match that. This is the single most likely correctness bug.

### 5.2 Stale block positions after Phase 2 edits

**Problem:** The Phase 2 loop called `backend.scan()` once, cached all `blocks[i].bodyEnd`, then applied edits. But editing block 0 **grows the document** by `len(edit)`, shifting **every subsequent block's `bodyStart` and `bodyEnd` forward** by that amount. Using stale positions for blocks 1..N caused edits to land at wrong offsets, corrupting text.

**Wrong code (what we had):**
```python
blocks = backend.scan()
for i in range(len(edits)):
    backend.apply_edit(start=blocks[i].body_end, end=blocks[i].body_end, inserted=edits[i])
```

**Fix:** Re-scan before **each** iteration:
```python
for i in range(len(edits)):
    blocks = backend.scan()  # <-- gets fresh positions
    backend.apply_edit(start=blocks[i].body_end, end=blocks[i].body_end, inserted=edits[i])
```

### 5.3 Stale block positions after Phase 3 deletions

**Problem:** Same as 5.2 but in reverse. Deleting from block 0 **shrinks the document** by `del[1] - del[0]`, shifting every subsequent block's positions **backward** by that amount. Using stale positions for blocks 1..N causes deletions to hit wrong characters or adjacent blocks.

**Fix:** Same pattern — re-scan before each iteration:
```python
for i in range(len(deletes)):
    if deletes[i] is None: continue
    blocks = backend.scan()  # <-- gets fresh positions
    backend.apply_edit(start=blocks[i].bodyStart + deletes[i][0],
                       end=blocks[i].bodyStart + deletes[i][1],
                       inserted="")
```

### 5.4 Empty model silently drops edits (SlotBackend / SyncPump)

**Problem:** Calling `backend.apply_edit()` on a **fresh SlotBackend** (empty model, no slots) returns `{ok: true}` but the edit is silently dropped. The `_mapFlatToSlot()` function finds no segments and returns `null`, so the pump never processes anything. The text never grows.

**Root cause:** The SlotBackend requires **existing slot structure** to map flat offsets to per-slot content splices. Edits into an empty model have no target slot.

**Workaround:** `backend.reset(phase1Text)` (which parses the full document and creates all slots) instead of trying to stream char-by-char into an empty model. Or, the first edit must create prose/block slots before content edits can land.

**Ported code must:** For Phase 1, either:
- Use `backend.reset(phase1Text)` to initialize the model (simpler, used in JS fix), or
- Seed the backend with an initial text that contains at least a prose slot, then stream into that.

### 5.5 Debounced scan worker (PieceBackend)

**Problem:** PieceBackend's `_scheduleScan(500)` runs the structural scan (which detects blocks) via a 500ms debounced timeout sent to a Web Worker. During rapid programmatic edits, the scan is continuously re-scheduled and **never fires**. The global `blocks` array stays `[]`, so Phase 2/3 see zero blocks.

**Fix:** After Phase 1 (regardless of streaming vs. `reset`), force the scan synchronously:
```python
# Clear the debounce timer
b._structure_timer = None
# Force immediate scan (inline, bypassing worker)
b._run_scan_sync()
# Then wait for worker to respond
for _ in range(240):
    await_next_frame()
    if len(backend.scan()) > 0: break
```
But this requires access to internal timer state. The cleaner JS fix was to call `backend.reset(phase1Text)` which rebuilds from scratch and then `_runScan()` forces immediate detection.

**Ported code must:** Ensure blocks are detected before Phase 2 starts. Either:
- Call `backend.reset(phase1Text)` (which sets up the model synchronously), or
- Expose a synchronous `scan_structure_now()` method on PieceBackend.

### 5.6 `bodyEnd` trailing newline in `buildExpectedBlockBodies` helper

**Problem:** `buildExpectedBlockBodies(content)` in JS extracts block bodies by splitting Phase 1 text on `\n` and looking for ` ``` ` markers. The bodies extracted this way **do not include trailing `\n`** because the last line before ` ``` ` has no newline after it. This is correct — it matches the backend. But if the expected-text builder and the body-extraction helper diverge on newline handling, block-body comparison will fail even when the full text matches.

**Ported code must:** Use a **single** function to compute the expected final text (including all edits/deletions) and derive per-block expected bodies from it. Do NOT compute them independently.

---

## 6. Summary of Files to Create/Modify

### Python

| File | Action |
|------|--------|
| `py/bench/stress_content.py` | **NEW** — `build_stress_content()` + `StressContent` dataclass |
| `py/bench/run.py` | **MODIFY** — add `--stress` CLI, `run_stress_test()`, import from `stress_content` |
| `py/tests/test_stress.py` | **NEW** — unit test that `build_stress_content` produces correct expected text |

### Rust

| File | Action |
|------|--------|
| `rust/core/src/stress.rs` | **NEW** — `StressContent` struct + `build()` + `run_stress_test()` |
| `rust/core/src/lib.rs` | **MODIFY** — add `pub mod stress;` |
| `rust/core/src/bin/benchmark.rs` | **MODIFY** — add `--stress` CLI, wire `run_stress_test` |
| `rust/core/tests/test_stress.rs` | **NEW** — integration test with correctness assertion |

---

## 7. Visual Stress Test GUI Integration

Both Python (Tkinter) and Rust (egui) have **visual stress test buttons** that
drive the 3-phase workload through the **real GUI pipeline**, so the user can
see blocks appear, text being typed, and deletions happening in real-time.

### Common pattern across all GUI platforms

| Phase | What the GUI does | User sees |
|-------|------------------|-----------|
| **Phase 1 (Load)** | `backend.reset(phase1_text)` then GUI refresh | Blocks appear in right panel |
| **Phase 2 (Type)** | `apply_transaction()` at `body_end` for each block via real edit pipeline | Text streams into block editors |
| **Phase 3 (Delete)** | `apply_transaction()` at `body_start + offset` for each delete via real edit pipeline | Text disappears from blocks |
| **Verify** | Full text + per-block body comparison against `expected` | ALL PASS or FAIL popup |

No special GUI runner is needed -- the framework's native `after()` timer (Tkinter)
or frame `tick()` (egui) advances through the steps one block at a time, so the
UI stays responsive and the user sees incremental changes.

### Python (Tkinter)

- `py/bench/stress_gui_runner.py` -- `StressGuiRunner` class
- Accepts `app` and `make_backend` factory function
- Uses `app.root.after(ms, callback)` to schedule each step
- Added **"Stress Test"** button in benchmark bar with Scale spinner

### Rust (egui)

- `rust/core/src/app.rs` -- `start_stress_test()` + `stress_tick()` methods
- `stress_tick()` is called each frame from `EframeApp::update()`
- Phase 2/3 advance one block per frame (no timer needed)
- Added **"STRESS"** button in topbar (orange) and in bench panel

### Architecture

```
User clicks "STRESS" btn --> start_stress_test()
  - builds content
  - switches to backend
  - loads Phase 1 doc

stress_tick() / after() tick:
  Phase 2: apply_transaction per block at body_end (append)
  Phase 3: apply_transaction per block at body_start + offset (delete)
  After Phase 3: correctness check + switch to next backend
```


## 8. Optional Enhancements

- **Real frame pacing in CLI**: Add `--frame-delay-ms N` flag to simulate rAF pacing (default 0 = no delay).
- **HTML/JSON report**: Emit structured output for comparison across languages.
- **Parametrized scale**: `--scale 1..5` controls workload size (same as JS).
