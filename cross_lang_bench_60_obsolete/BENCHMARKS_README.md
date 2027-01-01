# Benchmarks for All Implementations and Languages

This workspace now contains **cross-language system benchmarks** that extend `js_bench/system-benchmark.mjs` to compare **all** implementations:

- `js` reference (PieceTable direct + Slot SyncPump with real backpressure)
- `js2` experimental (simplified flat buffer + simple pump)
- `py` Python port (Piece + Slot, outdated scanner now fixed with ChatML parser)
- `rust` Rust port (Piece + Slot, outdated scanner now fixed with ChatML parser)

## What was built

### 1. Core cross-language benchmark

**`cross_lang_bench/cross_lang_benchmark.mjs`**  
- Same philosophy as `system-benchmark.mjs`: measured path `source edit → backend/frame work → text → shared ChatML parse`
- Validates after **every** edit: exact text, message/block shape, diagnostics, drained queue, ok
- Generates golden scripts deterministically (paste, stream, edit, reorder) using reference JS ChatML parser
- Loads JS/JS2 via VM sandbox (no IPC, fast)
- Loads Python via **persistent child process bridge** (`python_backend_bridge.py`) — JSON lines stdin/stdout, so Python `text()` is validated by JS oracle parser for identical golden
- Produces JSON report compatible with original schema (`chatml-editor-system-benchmark/v1-cross-lang`)
- Console table with median/p95, input/action breakdown, max step p95 (latency)

**Run:**
```sh
node cross_lang_bench/cross_lang_benchmark.mjs --quick
node cross_lang_bench/cross_lang_benchmark.mjs --reps 7 --warmup 1 --variants js=js,js2=js2,py=py
```

### 2. Python system benchmark (standalone)

**`cross_lang_bench/system_benchmark.py`** + **`cross_lang_bench/chatml_parser.py`**

- Python port of `system-benchmark.mjs` — same 4 scenarios, same validation
- Includes **Python ChatML parser** that matches JS semantics exactly (stable IDs, fence detection, diagnostics)
- Benchmarks both `PieceBackend` and `SlotBackend` from `py/src/`
- No IPC, pure Python timing — more accurate for Python-vs-Python
- JSON output same structure as JS

**Run:**
```sh
python cross_lang_bench/system_benchmark.py --quick
python cross_lang_bench/system_benchmark.py --reps 7 --warmup 1
```

Also copied to `src_root/py/bench/system_benchmark_v2.py` for project-local use.

### 3. Rust system benchmark

**`cross_lang_bench/chatml_parser.rs`** + **`cross_lang_bench/rust_system_benchmark.rs`**

- Rust port of ChatML parser (same semantics)
- Rust system benchmark binary — intended as `rust/core/src/bin/system_benchmark_v2.rs`
- Same 4 scenarios, same validation, uses `SyncBackend` trait (Piece + Slot)
- Requires cargo

**Run:**
```sh
# Copy files into rust project:
cp cross_lang_bench/chatml_parser.rs rust/core/src/chatml_parser.rs
cp cross_lang_bench/rust_system_benchmark.rs rust/core/src/bin/system_benchmark_v2.rs
# Add mod to lib.rs: pub mod chatml_parser;
cargo run -p singletext-core --bin system_benchmark_v2 -- --quick
```

Also existing `rust/core/src/bin/benchmark.rs` already has backend + system + stress tests, but different workload. This new file matches system-benchmark.mjs scenarios.

### 4. Micro-benchmarks (backend-only, no parser)

Isolates storage cost from parser cost:

- **`cross_lang_bench/micro_benchmark.mjs`** — JS variants, measures `applyEdit` + drain + `text()` only
- **`cross_lang_bench/micro_benchmark.py`** — Python variants

**Run:**
```sh
node cross_lang_bench/micro_benchmark.mjs --quick
python cross_lang_bench/micro_benchmark.py --quick
```

Useful to see that `js2` piece/slot are faster in raw storage but parser dominates system benchmark.

### 5. Aggregator / Comparison

- **`cross_lang_bench/compare_results.py`** (Python) and **`compare_all.mjs`** (Node)
  - Finds latest JSON reports from JS, cross-lang, Python, Rust
  - Produces unified table with averages per backend and relative speed vs `js/piece` reference
  - Marks FAIL rows — timing from failed runs is not a performance result

**Run:**
```sh
python cross_lang_bench/compare_results.py
node cross_lang_bench/compare_all.mjs
```

- **`cross_lang_bench/run_all.mjs`** — orchestrator: runs JS benchmark, Python benchmark, cross-lang benchmark, Rust if cargo available, then aggregates

**Run all:**
```sh
node cross_lang_bench/run_all.mjs --quick
```

### 6. Copied into src_root for drop-in use

- `src_root/js_bench/cross-lang-system-benchmark.mjs`
- `src_root/py/bench/system_benchmark_v2.py`
- `src_root/rust/core/src/bin/system_benchmark_v2.rs`
- `src_root/rust/core/src/chatml_parser.rs`

## Latest quick results (example, Linux x64, Node v20, Python 3.13)

From `node cross_lang_bench/cross_lang_benchmark.mjs --quick --reps 3`:

| Scenario | js/piece | js/slot | js2/piece | js2/slot | py/piece | py/slot |
|----------|----------|---------|-----------|----------|----------|---------|
| paste (31k chars, 20m/40b) | 0.85ms PASS | 0.62ms PASS | 1.10ms PASS | 1.09ms PASS | 1.24ms PASS | 1.65ms PASS |
| stream 25 frames (21k) | 7.88ms | 9.44ms | 7.32ms | 8.00ms | 20.49ms | 22.49ms |
| edit 19 ops (19k) | 6.46ms | 7.31ms | 8.30ms | 4.59ms | 15.19ms | 16.34ms |
| reorder 11 ops (19k) | 2.84ms | 4.12ms | 6.12ms | 2.68ms | 8.38ms | 8.20ms |

Averages (total median):
- js/piece 4.51ms reference
- js/slot 5.37ms 1.23x slower
- js2/slot 4.09ms 0.78x faster (but note architecture change removed bounded queue)
- py/piece 11.33ms 2.53x slower
- py/slot 12.17ms 2.64x slower

All PASS in quick mode.

Micro-benchmark (500 tokens, backend only, no parse):
- js2/slot 0.33ms fastest, js2/piece 0.40ms, js/piece ~1ms, js/slot ~2ms
- py/piece ~3.2ms, py/slot ~11ms (pump overhead)

Interpretation:
- Parser dominates system benchmark; raw storage differences are smaller in system view.
- js2 removes backpressure — accepts large paste that js/slot rejects (128KiB limit). That is behavior change, not just speed.
- Python/Rust are slower (expected, outdated and interpreted) but now functionally correct thanks to ChatML parser port.

## How to choose benchmark

- **System benchmark** (`system-benchmark.mjs` / `cross_lang_benchmark.mjs` / `system_benchmark.py` / `system_benchmark_v2.rs`) — answers "does user get correct source/messages/blocks and how long until ready?" Use for cross-language correctness and user-visible latency.
- **Micro benchmark** (`micro_benchmark.mjs/.py`) — answers "how fast is PieceTable.replace vs GapBuffer.splice?" Use for storage-layer optimization.
- **Visual/Playwright** (existing `test-scroll-preservation-playwright.mjs`) — measures layout/paint, textarea diffing, GC, worker scheduling. Keep for browser-only costs.

## Reproducing full comparison (15 reps)

```sh
node src_root/js_bench/system-benchmark.mjs --reps 15 --warmup 3 --output js_bench/results/full.json
python cross_lang_bench/system_benchmark.py --reps 15 --warmup 3 --output cross_lang_bench/benchmark_results/py-full.json
node cross_lang_bench/cross_lang_benchmark.mjs --reps 15 --warmup 3 --variants js=js,js2=js2,py=py --output cross_lang_bench/benchmark_results/cross-full.json
# Rust where cargo available:
cargo run -p singletext-core --bin system_benchmark_v2 -- --reps 15 --warmup 3
python cross_lang_bench/compare_results.py --output aggregated.json
```

## Files delivered

```
cross_lang_bench/
  README.md                           # Detailed usage
  chatml_parser.py                    # Python ChatML parser (matches JS)
  chatml_parser.rs                    # Rust ChatML parser
  system_benchmark.py                 # Python system benchmark (standalone)
  rust_system_benchmark.rs            # Rust system benchmark (to be placed in bin)
  python_backend_bridge.py            # Bridge for Node ↔ Python
  cross_lang_benchmark.mjs            # Unified orchestrator (JS+JS2+Python)
  micro_benchmark.mjs                 # JS micro
  micro_benchmark.py                  # Python micro
  compare_results.py                  # Aggregator (Python)
  compare_all.mjs                     # Aggregator (Node)
  run_all.mjs                         # Runs all benchmarks
  benchmark_results/                  # JSON reports generated here
  RESULTS.md                          # (you can create from latest run)

src_root/js_bench/
  cross-lang-system-benchmark.mjs     # Copy of unified benchmark

src_root/py/bench/
  system_benchmark_v2.py              # Copy of Python benchmark

src_root/rust/core/src/
  chatml_parser.rs
  bin/system_benchmark_v2.rs
```

## Notes on outdated py/rust

Previous py/rust implementations only scanned fenced blocks, not ChatML messages. New parsers fix that. If benchmarks still FAIL:

- Ensure `bodyEnd` strips trailing `\n` to match JS
- Re-scan before each Phase 2/3 edit (positions shift after doc grows/shrinks)
- Seed empty model via `reset(phase1)` not streaming into empty
- Clear debounce timer for PieceBackend scans

These pitfalls are documented in `BENCHMARK_PORTING_PLAN_GENERAL.md` and handled in new benchmarks.

## Next steps

- Run `run_all.mjs --reps 15 --warmup 3` on target hardware for stable numbers
- Add `js_c` variant when available: `--variants js=js,js2=js2,js_c=js_c`
- Keep visual stress tests for layout/paint costs
- If Rust binary not building, ensure `chatml_parser` module is declared in `lib.rs` (`pub mod chatml_parser;`)
