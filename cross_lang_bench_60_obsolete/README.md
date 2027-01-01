# Cross-Language System Benchmarks

This directory provides **comparable headless benchmarks** for all implementations and languages, matching the philosophy of `js_bench/system-benchmark.mjs`:

> Measured path: **source edit → backend work / queued frame → backend.text() → shared ChatML parse**

- Does **NOT** measure DOM, layout, paint, or browser GC
- Validates after **every** edit: exact source text + parsed message/block topology + diagnostics + drained queue
- Reports median/p95 of **complete validated sessions**, not micro-ops

## Reference vs Experimental vs Outdated

- **js** — reference implementation (PieceBackend direct + SlotBackend SyncPump with real backpressure). The oracle for correctness.
- **js2** — experimental simplification (flat string buffer + simple pump, no bounded queue). Should be functionally correct but architecture differs.
- **py** — Python port, currently outdated relative to js (fenced-block-only scanner, no ChatML message parser). This benchmark includes a Python ChatML parser that matches JS semantics.
- **rust** — Rust port, also outdated (similar). Includes Rust ChatML parser port.

## Files

| File | Purpose |
|------|---------|
| `chatml_parser.py` | Python port of `js/src/chatml-parser.js` — reference parser for validation |
| `chatml_parser.rs` | Rust port of same parser |
| `system_benchmark.py` | **Python system benchmark** — direct port of `system-benchmark.mjs` to Python. Benchmarks `py/src/piece_backend.py` and `slot_backend.py` with same 4 scenarios |
| `rust_system_benchmark.rs` | **Rust system benchmark** — intended as `rust/core/src/bin/system_benchmark_v2.rs`. Same 4 scenarios |
| `python_backend_bridge.py` | Bridge for Node orchestrator to talk to Python backends via stdin/stdout JSON lines. Allows `cross_lang_benchmark.mjs` to benchmark Python with same timing path as JS |
| `cross_lang_benchmark.mjs` | **Unified Node orchestrator** — generates golden scripts using JS reference parser, then runs them against JS, JS2, and Python (via bridge). Produces JSON compatible with original system-benchmark |
| `compare_results.py` | Aggregates latest JSON reports from JS, Python, Rust into unified comparison table with relative speed vs `js/piece` reference |
| `run_all.mjs` | Runs all benchmarks sequentially (JS, Python, cross-lang, Rust if cargo available) then aggregates |

## Scenarios (same as system-benchmark.mjs)

All start from same scratch source text, every change goes through `backend.applyEdit({start,end,inserted})`, `reset()` only for initial state.

| Scenario | Models |
|----------|--------|
| `paste` | Select-all + paste large ChatML document (80 msgs / 240 blocks full, 20/40 quick) |
| `stream` | Paste doc then append one LLM chunk per visible frame to live code block (96 frames full, 24 quick) |
| `edit` | Paste doc + small inserts/replaces/deletes inside many code blocks (48 ops full, 18 quick) |
| `reorder` | Paste doc + cut/insert whole messages and fenced blocks at new source positions |

Golden final document is deterministic. After every edit the runner checks:

1. `backend.text() === golden source`
2. `ChatMLSyntax.parse()` shape matches golden (roles, block titles, open/closed, offsets, diagnostics)
3. Queued backend has drained (pump.depth==0, no pending rAF)
4. Edit not rejected (`ok:false`)

Timing includes edit + queue drain + `text()` + shared parser. Does NOT include oracle computation or JSON output.

## Running

### Quick smoke (all languages)
```sh
node cross_lang_bench/run_all.mjs --quick
```

### Individual

**JS reference vs experimental (original style):**
```sh
node src_root/js_bench/system-benchmark.mjs --quick
# or
node src_root/js_bench/system-benchmark.mjs --reps 7 --warmup 1
```

**Python standalone (same scenarios):**
```sh
python cross_lang_bench/system_benchmark.py --quick
python cross_lang_bench/system_benchmark.py --reps 7 --warmup 1
```

**Cross-lang Node orchestrator (JS + JS2 + Python bridge):**
```sh
node cross_lang_bench/cross_lang_benchmark.mjs --quick
node cross_lang_bench/cross_lang_benchmark.mjs --reps 7 --warmup 1 --variants js=js,js2=js2,py=py
```

**Rust (requires cargo):**
```sh
# Copy rust_system_benchmark.rs + chatml_parser.rs into rust/core/src/bin/
# Ensure they are modded as system_benchmark_v2.rs
cargo run -p singletext-core --bin system_benchmark_v2 -- --quick
cargo run -p singletext-core --bin system_benchmark_v2 -- --reps 7 --warmup 1

# Or old benchmark (different workload)
cargo run -p singletext-core --bin benchmark -- --all --stress --scale 2
```

**Aggregate comparison:**
```sh
python cross_lang_bench/compare_results.py
```

## Output

- Console table:
```
scenario  backend                         check  total median   total p95  input median  action median  max step p95  result
paste     js/piece                        PASS   4.17 ms        6.52 ms    ...
...
```

- JSON report: `cross_lang_bench/benchmark_results/cross-lang-benchmark-<iso>.json`
  Same schema as original `chatml-editor-system-benchmark/v1` with `v1-cross-lang` extension, includes `rows` and `samples` with pass/fail + shape.

Failures must be fixed before comparing timings. A `FAIL` timing must never be used to claim faster.

## Why Python/Rust are "outdated" and what this fixes

Previous Python/Rust scanners only parsed fenced code blocks (` ``` `), not ChatML message boundary delimiters (the message start/end tokens). They could not produce same `message/block` topology as JS reference.

This suite adds:

- **Python ChatML parser** (`chatml_parser.py`) that matches JS semantics exactly, including stable IDs via previous tree, diagnostics for unclosed messages/fences, fence mark ` ``` ` vs `~~~`, etc.
- **Rust ChatML parser** (`chatml_parser.rs`) same.
- **Python system benchmark** that uses that parser for validation, replicating JS's `semanticShape` check.
- **Bridge** so Node can validate Python's `text()` output with JS reference parser, ensuring cross-language golden is identical.

If Python/Rust backends still fail validation (text mismatch, shape mismatch, ok:false), they need backend fixes, not benchmark changes. Common pitfalls (from `BENCHMARK_PORTING_PLAN_GENERAL.md`):

- `bodyEnd` off-by-one trailing newline
- Stale block positions after Phase 2/3 edits (must re-scan before each edit)
- Empty model silently drops edits (SlotBackend needs existing slot structure)
- Debounced scan worker (PieceBackend) — ensure blocks detected before Phase 2

## Reading the numbers

- **total** — from first user source edit to final parser result
- **input** — initial select-all/paste step
- **action** — all later stream/edit/reorder steps
- **max step p95** — latency-oriented: p95 of slowest user-visible step per run
- **result** — final source chars and parsed message/block count

Do not compare `PASS` vs `FAIL`. First fix failed behavior.

## Extending to new variants (e.g., js_c)

Add directory with `src/piece-backend.js`, `slot-backend.js`, `chatml-parser.js` then:

```sh
node cross_lang_bench/cross_lang_benchmark.mjs --variants js=js,js2=js2,js_c=js_c --reps 15 --warmup 3
```

For Python, add backend that implements same interface (`reset(text)`, `apply_edit({start,end,inserted}) -> {ok:bool}`, `text() -> str`, `scan()`, `pump.drain()`), then register in `system_benchmark.py`.

For Rust, implement `SyncBackend` trait (`reset`, `apply_edit`, `text`, `scan`, `drain_pump`) and add to `rust_system_benchmark.rs` runner.

## Notes

- Python bridge IPC adds overhead; the standalone `system_benchmark.py` timing (without IPC) is more accurate for Python-vs-Python. Cross-lang table notes IPC overhead.
- Rust benchmark requires cargo; if not available, `run_all.mjs` skips it but still compares JS+Python.
- The benchmark is intentionally headless; keep visual/Playwright stress tests for layout/paint, GC, worker scheduling.

