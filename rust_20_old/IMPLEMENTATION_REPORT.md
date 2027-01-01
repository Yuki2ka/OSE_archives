# GPUI benchmark port — implementation report

## Delivered

- GPUI toolbar now includes **BENCH** and **▶ STRESS** controls.
- The retained benchmark panel provides five scenario selectors (`typing`, `llm1`, `llm5`, `firehose`, `swap`), bounded token controls (100–50,000), and **Run LLM×5**, **Run Firehose**, and **Run Selected** actions.
- Benchmark output is a vertically scrollable, read-only rendering of `SingleTextApp::bench_output`; figures and correctness text therefore come from the shared core engine rather than UI-side calculations.
- Stress state is visible outside the panel, and repeat stress clicks are ignored while the three-phase test runs.
- Status bar preserves Pump `ops applied/dropped` reporting and now correctly marks the active Piece backend as selected.
- Toasts are rendered with the application accent treatment and expire automatically. The retained view is kept live until expiry.
- Fixed stale byte-length assertions in the deterministic stress-content tests. The current UTF-8 scenario contains an em dash, making the prior constants incorrect.

## Validation performed (2026-07-22)

```text
cargo check -p singletext-gpui                 PASS
cargo test -p singletext-core                  PASS (30 tests)
cargo run -p singletext-core --bin benchmark -- --stress --scale 2
                                                PASS
  PieceTable: ALL PASS (1392 chars)
  SyncPump:   ALL PASS (1392 chars)
python3 -m pytest -q py/tests                  PASS (30 tests)
```

The GUI was compile-checked against the current unpinned GPUI/GPUI-component sources specified by the project README. A live window was not started in this headless environment.
