# Comparable headless editor benchmarks

`system-benchmark.mjs` compares **`js` and `js2`** at the same user-visible boundary:

```text
source edit → backend work / queued frame → source text → shared ChatML parse
```

It deliberately does **not** benchmark only `PieceTable.replace`, `GapBuffer.splice`, or parser calls in isolation. It also deliberately does **not** mount DOM cards: that is the visual benchmark's responsibility. Here, a completed job means that the data which `app.js` would render is ready.

## Run

From the extracted source root:

```sh
node js_bench/4/system-benchmark.mjs
```

Useful variants:

```sh
# Small, fast smoke run. It still checks all correctness conditions.
node js_bench/4/system-benchmark.mjs --quick

# More stable numbers for a comparison
node js_bench/4/system-benchmark.mjs --reps 15 --warmup 3

# Focus on the two structural workloads
node js_bench/4/system-benchmark.mjs --scenarios paste,reorder

# Add another implementation when its directory is available
node js_bench/4/system-benchmark.mjs --variants js=js,js2=js2,js_c=js_c
```

A detailed JSON report is written to `js_bench/4/results/` unless `--output FILE` is supplied. The process exits non-zero if **any** repetition fails validation. A `FAIL` timing must never be used to claim a backend is faster.

## Real interaction scripts

All scripts start with the same existing source text, and every document change goes through the normal backend method:

```js
backend.applyEdit({ start, end, inserted })
```

`reset(…)` is used only to establish the editor's already-visible startup text; it is not used as a shortcut for a user paste.

| Scenario | User action being modeled | What is checked |
| --- | --- | --- |
| `paste` | Select all in source and paste a large ChatML document. | Exact pasted text; all messages and fenced blocks parsed. |
| `stream` | Paste a normal document, then append one LLM chunk per visible frame to a live code block. | Every intermediate frame, final source text, parser topology, and drained queue. |
| `edit` | Paste a document and make small inserts, replacements, and deletions inside many code blocks. | Every intermediate projection state and final result. |
| `reorder` | Paste a document, cut/insert whole messages and fenced code blocks at new source positions. | Exact structural reordering result after every cut and insert. |

The final document is a deterministic golden string. After **every** edit, the runner verifies:

1. `backend.text()` exactly equals the golden source string;
2. the shared `ChatMLSyntax.parse()` output has the same message roles, block titles, open/closed state, offsets, and diagnostics as the golden result;
3. a queued backend has no work left before the frame is declared complete;
4. an edit was not rejected (`{ ok: false }`).

The timing includes the edit, any scheduled queue drain for that frame, `backend.text()`, and the shared parser. It does not include the separate reference/oracle computation or JSON output.

## Reading the output

The summary reports median and p95 of **complete validated sessions**, not only the best run:

- **total** — from first user source edit in the script to the final parser result;
- **input** — the initial select-all/paste step;
- **action** — all later stream/edit/reorder steps;
- **max step p95** — a latency-oriented number: p95 of the slowest user-visible step in each run;
- **result** — final source characters and parsed message/block count.

Do not compare a `PASS` number with a `FAIL` number. First fix the failed behavior.

## Why this is needed for `js` vs `js2`

`js2` is not merely a formatting refactor of `js`:

- it removes backend-owned structural scanning and gives the shared ChatML parser responsibility for message/block structure;
- its `PieceTextBackend` retains the piece-table text store but removes the old structural-range/worker machinery;
- its `SlotBackend` becomes a flat string buffer plus a simple queued pump, removing the old slot model, bounded queue, and backpressure behavior.

Therefore a microbenchmark that invokes only `text()` or only `applyEdit()` does **not** compare the same amount of work. This suite instead measures the current editor pipeline used by `app.js`: edit the authoritative source, settle the frame, and parse the result that drives the projections.

That is appropriate for answering **“does the user get the correct source/messages/blocks, and how long until that state is ready?”** It does not claim to measure browser layout, paint, textarea diffing, GC, or worker scheduling. Keep the visual/Playwright stress tests for those concerns.
