# Sync architecture benchmark results

Run date: 2026-08-03 UTC. Host: Python 3.13.14 / Node 20.20.2. Each row used
three repetitions after one warm-up; medians below include the edit loop and
final SyncPump drain, but exclude backend setup. Every run validated exact final
serialized text.

Commands:

```bash
python3 py_88/compare/benchmark_versions.py --tokens 4000 --reps 3 \
  --output py_88/compare/benchmark_results/python_4000.json
node js_88/compare/benchmark_versions.mjs --tokens 4000 --reps 3 \
  --output js_88/compare/benchmark_results/javascript_4000.json
```

## MessageStore 78 -> 88

`speedup` is old median divided by new median; values above 1.00 mean 88 was
faster. All rows passed correctness validation.

| workload | Python 78 ms | Python 88 ms | Python speedup | JS 78 ms | JS 88 ms | JS speedup |
|---|---:|---:|---:|---:|---:|---:|
| message stream | 11.638 | 16.906 | 0.69x | 6.176 | 13.060 | 0.47x |
| large message stream | 15.554 | 15.115 | 1.03x | 4.857 | 12.407 | 0.39x |
| source stream | 24.804 | 24.385 | 1.02x | 15.026 | 14.520 | 1.03x |
| block stream | 18.012 | 28.245 | 0.64x | 10.671 | 19.701 | 0.54x |
| paste + first scan | 318.212 | 329.237 | 0.97x | 65.063 | 74.138 | 0.88x |

The important architectural result is the source-stream path: 88 avoids the
old per-edit ChatML materialization/reconciliation and is approximately even
or slightly faster on this run. The direct body microbenchmark is not faster
in these Python/JS ports because the runtimes' native string concatenation and
rope implementations are highly optimized; the new gap buffers trade some
runtime-specific overhead for predictable message-local mutation and the same
message-authority semantics as Rust 88. The benchmark is intentionally kept so
future implementations can improve that hot loop without changing correctness.

## GUI stress parity fix

The Rust GUI scenario is `full-15 (scale 1)`. It leaves **8 messages and 8
visible completed code blocks** in the final document. The final streamed
assistant turn deliberately contains an unfinished/malformed fence; it remains
in the diagnostic parse tree but is excluded from the visible scanner-backed
block cards, matching Rust egui.

The Python and JavaScript GUI runners now produce the same final serialized
text across MessageStore, PieceTable, and SyncPump. The parity regression tests
assert 8 blocks, 8 messages, and byte-for-byte identical final text.

Failure reports now include the first mismatch offset, expected/actual character
counts, message/block counts, nearby expected/actual text, parser diagnostics,
and any operation exceptions instead of only printing `FAIL`.

Fixes included:

- Python GUI stress used `body_end` instead of the parser's `bodyEnd`, causing
  streamed chunks to be inserted at offset zero and corrupting the gap buffer.
- Python and JS gap-buffer move operations could expose gap sentinels after a
  cursor jump; both implementations now preserve the gap invariant.
- JS stress appends previously fabricated a nonexistent message ID, so the
  MessageStore silently dropped appended turns.
- JS `parse(text, null)` bypassed the parser default and aborted stress ops.
- Slot reconciliation now resolves `__new__` placeholders and rebuilds newly
  appended fenced markdown into slots.
- The visible block projection uses completed bare-fence scans, while the parse
  tree still retains unfinished fences for diagnostics.

## Control backends and queue behavior

| runtime / workload | PieceTable median | SyncPump median |
|---|---:|---:|
| Python message stream | 55.132 ms | 246.357 ms |
| Python source stream | 51.587 ms | 243.439 ms |
| JS message stream | 24.035 ms | 93.909 ms |
| JS source stream | 14.380 ms | 55.763 ms |

For the 4,000-operation firehose, both runtimes rejected 940 offers after the
512-operation / 128 KiB queue limit, demonstrating real backpressure. JS 88's
firehose median was 0.907 ms versus 2.647 ms for JS 78 after fixing queue
compaction and slot reconciliation: consumed queue entries are discarded rather
than replayed, and appended fenced markdown is rebuilt into real slots.

Raw JSON reports are in:

- `py_88/compare/benchmark_results/python_4000.json`
- `js_88/compare/benchmark_results/javascript_4000.json`

Quick 500-operation reports are also present beside them. Rust could not be
compiled in this container because `cargo` is not installed; the Python and
JavaScript ports were tested independently against the Rust 88 architecture
and their full local test suites passed.
