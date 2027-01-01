# First full run — interpretation

This is a **local baseline**, not a universal speed claim.

Command:

```sh
node js_bench/4/system-benchmark.mjs --reps 7 --warmup 1
```

Host: Node `v20.20.2`, Linux x64.  The numbers below are medians of complete runs; p95 is in parentheses. Every `PASS` row had exact final source text, the expected ChatML message/block topology and diagnostics, and no queued work remaining after every source edit.

| Scenario | Final result | `js` Piece | `js` Slot | `js2` Piece | `js2` Slot |
| --- | --- | ---: | ---: | ---: | ---: |
| Large select-all/paste | 361,104 chars; 80 messages / 240 blocks | **PASS** 4.17 ms (6.52) | **FAIL** — rejected input | **PASS** 4.63 ms (8.04) | **PASS** 4.20 ms (6.49) |
| Stream 96 visible frames | 140,684 chars; 36 / 108 | **PASS** 168.00 ms (238.92) | **PASS** 160.21 ms (168.28) | **PASS** 164.40 ms (168.09) | **PASS** 169.49 ms (174.69) |
| 48 code-block edits | 122,501 chars; 36 / 108 | **PASS** 80.53 ms (99.17) | **PASS** 77.06 ms (84.93) | **PASS** 84.41 ms (93.79) | **PASS** 80.92 ms (89.86) |
| 4 message + 6 fenced-block moves | 122,876 chars; 36 / 108 | **PASS** 31.70 ms (35.69) | **PASS** 33.61 ms (38.83) | **PASS** 33.74 ms (38.01) | **PASS** 35.59 ms (42.64) |

## What this tells us

1. **`js2` is functionally correct for the tested editor pipeline.** It produced the required source and parser result for every `PASS` case.
2. **There is no evidence here that `js2` is generally faster.** In the realistic stream/edit/reorder runs the four passing implementations are close, and different rows have different winners. The shared full-document parser is a substantial part of the measured user-visible work.
3. **The large-paste difference is behavior, not merely speed.** The old `js` Slot backend has a 128 KiB queue-byte limit. Its `applyEdit` returns `{ ok: false }` for the 361 KiB select-all replacement, so the source remains the small scratch document. Its 0.03 ms timing is intentionally marked `FAIL` and must not be compared with the successful rows. `js2` Slot has removed that bounded-queue/backpressure behavior and accepts this paste.
4. **The `js2` change is a real architecture change.** It removes the old backend-owned structure models/scans and relies on the shared ChatML parser in `app.js` to produce messages and code blocks. That makes the current UI pipeline simpler, but it also removes the old Slot backend's queue limits and structural API. It is not safe to call it a performance-only refactor.

Run the suite with more repetitions on the target browser/CPU before deciding on a small difference:

```sh
node js_bench/4/system-benchmark.mjs --reps 15 --warmup 3
```

If `js_c` is another implementation, it was not present in the supplied source. Add it without changing the workloads, for example:

```sh
node js_bench/4/system-benchmark.mjs --variants js=js,js2=js2,js_c=js_c --reps 15 --warmup 3
```

The benchmark is intentionally headless: it includes source edits, queue completion, text materialization, and shared parsing, but not DOM card creation/layout/paint. Keep the existing visual/Playwright tests for those browser-only costs.
