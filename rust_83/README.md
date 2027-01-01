# SingleText — Standalone Rust Multi-Frontend & Swappable Backend Workspace (`singletext-core`, `eframe`, & `GPUI`)

A high-performance, low-latency markdown block editor built around one shared document engine with runtime-swappable synchronization backends. Faithfully ported from `reference_js_unified`, this repository is structured as a **clean multi-crate workspace** for core/console/eframe plus a deliberately separate GPUI manifest so API/eframe builds never resolve Zed dependencies.

1. **`singletext-eframe`**: Pure native egui/eframe desktop frontend.
2. **`singletext-gpui`**: Native desktop frontend built on **GPUI** (`zed`'s GPU-accelerated UI framework) + `gpui-component`.
3. **`singletext-core`**: The GUI-agnostic editor engine featuring both **PieceTable (direct)** and **SyncPump (slot)** synchronization backends, exact position mapping, an asynchronous structure scanner, and an automated multi-LLM benchmark harness.

---

## 🏗️ Workspace Architecture & Synchronization Modes

A high-performance, low-latency editor of structured text blocks, e.g. markdown, chatML

```
.
├── Cargo.toml                  # Root workspace: core + console + eframe only (GPUI excluded)
├── BUILD_VARIANTS.md           # Deterministic build/run matrix
├── core/                       # singletext-core: GUI-agnostic editor engine & backends
│   ├── Cargo.toml
│   ├── benches/
│   │   └── sync_bench.rs       # Criterion benchmark suites
│   ├── tests/
│   │   └── test_sync_backends.rs # Comprehensive back-to-back integration tests
│   └── src/
│       ├── lib.rs              # Crate root
│       ├── backend.rs          # SyncBackend trait & BackendStats definitions
│       ├── piece_backend.rs    # PieceBackend: Direct synchronous PieceTable + Fenwick shifts
│       ├── slot_backend.rs     # SlotBackend: SyncPump bounded queue + GapBuffer SlotModel
│       ├── piece_table.rs      # PieceNode treaps & Suffix-Delta Fenwick Tree
│       ├── scanner.rs          # Asynchronous structure scanner & stable IDs
│       ├── history.rs          # 700ms origin-merged undo/redo stack
│       ├── app.rs              # SingleTextApp state machine & transactions
│       └── bin/
│           └── benchmark.rs    # Scripted multi-LLM comparison harness (typing, llm1, llm5, firehose, swap)
├── eframe-frontend/            # singletext-eframe: egui/eframe frontend
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs
│       └── ui.rs               # Multi-pane views, layout switcher, & backend toggle
├── console/                    # singletext-console: GUI/Zed-free stdio adapter
│   ├── Cargo.toml
│   └── src/main.rs
└── gpui-frontend/              # standalone singletext-gpui manifest, excluded from root workspace
    ├── Cargo.toml              # GPUI/Zed deps live only here
    └── src/
        └── main.rs             # SingleTextView, InputState sync, layout switcher, & backend toggle
```

---

## ⚡ Swappable Runtime Synchronization Backends (`SyncBackend`)

Both frontends allow toggling the active engine backend right from the topbar (`[SyncPump] / [PieceTable]`):

### 1. **`PieceBackend` (`PieceTable (direct)`)**
- **Single PieceTable Treap (`piece_table.rs`)**: Separates original buffer (`source = 0`) from incremental additions (`source = 1..`). Operates with $O(\log N)$ slicing and patching (`replace`, `slice`).
- **PositionShiftIndex (Suffix-Delta Fenwick Tree)**: Tracks character range shifts across block boundaries in bitwise $O(\log N)$ time (`cursor & cursor.wrapping_neg()`).
- **Synchronous Direct Sync**: No queueing or backpressure. Every keystroke applies synchronously (`Direct sync`, `#2cab63` indicator) and debounces a background worker scan for structural boundary changes ($500\text{ms}$).

- **Markdown Fenced Block Scanner (`scanner.rs`)**: Detects ` ``` ` fences, extracts preceding block titles (`has_name = true`), assigns stable IDs (`assign_stable_ids`), and debounces $500\text{ms}$ structure scans across a background worker thread (`scan_tx` / `scan_rx`).
- **Undo/Redo History (`history.rs`)**: Automatically merges successive character insertions/deletions within $700\text{ms}$ from identical editing origins.

### 2. **`SlotBackend` (`SyncPump (slot)`)**
- **SlotModel (`slot_backend.rs`)**: An ordered sequence of independent slots (`kind: "prose" | "block"`), each backed by its own dedicated `GapBuffer` (`buf = GapBuffer::new(...)`).
- **SyncPump (Bounded Queue & Coalescing)**: Implements real backpressure (`max_queue = 512`, `max_queue_bytes = 128KB`, `max_batch_bytes = 16KB`). When `apply_edit()` is called, `SyncPump` queues operations (`PumpOp::Splice` / `PumpOp::Append`), coalesces consecutive appends to the same slot (`last.slot_id == d.slot_id`), and drains inside an atomic `model.transaction(...)` lock.
- **Full Reconcile on Boundary Edits**: If an edit touches a block name line or fence line (`touches_name`), `SlotBackend` reconciles the full authoritative document (`plan_reconcile`), preserving stable IDs and keeping live views exactly in sync without corruption.

---

## 🎨 GPUI & `eframe` Frontend Features

Both `singletext-eframe` and `singletext-gpui` maintain exact feature parity:
- **Live Input Synchronization & Caret Safety**: GPUI's `SingleTextView` synchronizes the piece/slot buffer with `InputState` code editors (`source_input` + `block_inputs`). By verifying focus state (`input.focus_handle(cx).is_focused(window)`), whitespace parity, and stable block IDs, editors are preserved across structure scans without ever resetting the user's caret (`0..0`) during active typing.
- **Real-Time Layout Switcher**: `[]  Source`, `[|] Split`, `[] Blocks` (`LayoutMode`).
- **Real-Time Backend Switcher**: Toggles between `SyncPump` and `PieceTable` at runtime with live status bar feedback (`slot pump` vs `piece buffer`, `ops (applied / dropped)`).
- **Block Projection Headers**: Sequential numbering (`01`, `02`), titles (`block.name`), live range coordinates (`start:end`), and stale mapping alerts (`mapping pending`).
- **Direct Sync & Debounce Indicators**: Real-time status in the top bar (`DIRECT SYNC` green `#2cab63` vs `STRUCTURE PENDING` amber `#ff5b35`), plus live status indicators at the bottom (`chars`, `blocks`, `direct patches`, `buffer_status`).
- **Native File Dialogs**: Integrated with `rfd::FileDialog` (`OPEN` and `SAVE AS` markdown files right from your desktop).


---

## 🛠️ Building, Testing, & Benchmarking

### 1. Run Complete Integration & Unit Test Suite
Runs tests across `PieceTable` and `SyncPump` (offset mapping, live keystroke sync, delete equal-adjacent chars, block rename, name length changes, boundary deletions, mixed sequences):
```bash
cargo test --workspace
```

### 2. Run Multi-Backend Benchmark Harness
Simulates 5 scripted high-throughput LLM & typing scenarios (`typing`, `llm1`, `llm5`, `firehose`, `swap`) across both backends back-to-back and reports wall time, ops, applied, dropped, and coalesced stats:
```bash
cargo run -p singletext-core --bin benchmark -- 4000
```

### 3. Run Criterion Micro-Benchmarks
```bash
cargo bench -p singletext-core
```

### 4. Deterministic build/run variants

Use the thin Python wrappers so every variant shares `rust_80/target` and only resolves the selected dependency family. See `BUILD_VARIANTS.md` for the full matrix.

```bash
python build-and-run-console.py -- --mock --send "hello"
python build-and-run-api-console.py -- --api http://127.0.0.1:1234 local-model --send "hello"
python build-and-run-eframe-api.py      # eframe + HTTP; no Zed/GPUI, no llama.cpp
python build-and-run-gpui-api.py        # GPUI/Zed only in this explicit variant
```

GUI builds include a `▲ Console` / `▼ Console` toolbar toggle, matching the FFI prototype. On Windows it opens a usable native REPL; plain console input creates new `user` messages in the same canonical ChatML document and starts generation through the same core path as SEND. Assistant stream events are mirrored back to the console.
