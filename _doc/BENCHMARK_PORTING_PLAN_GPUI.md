# Porting Plan: eframe Frontend → GPUI Frontend

## Current State

| Component | Status | Location |
|-----------|--------|----------|
| `singletext-core` engine | **Complete** — all editing, stress test, benchmarks | `rust/core/src/app.rs`, `stress_content.rs` |
| eframe / egui frontend | **Complete** — full UI with stress + bench | `rust/eframe-frontend/src/ui.rs` |
| GPUI frontend | **Partial** — core editor + topbar, no stress/bench UI | `rust/gpui-frontend/src/main.rs` |

**Goal:** Add the missing benchmark/stress-test UI and wiring to `gpui-frontend` so feature parity with eframe is achieved.

---

## 1. Frontend-Independent (Already in `singletext-core`)

Do **not** reimplement these in the GPUI crate.

### Engine (`app.rs`)

- `SingleTextApp` struct + all fields
- `new()`, `tick()`, `apply_transaction()`, `fallback_diff()`
- File I/O: `open_file()`, `save_to_file()`, `load_initial_text()`, `serialize_document()`
- Undo/redo: `undo()`, `redo()`
- Backend switching: `switch_backend()`, `sync_block_texts()`
- Structure scanning: `schedule_structure_scan()`, `run_structure_scan()`, `accept_structure_scan()`
- Compaction: `schedule_compaction()`, `compact_now()`
- Append block: `append_block()`
- Reset: `reset_document()`
- Toast: `show_toast()`
- Stress test: `start_stress_test()`, `stress_tick()`, `_switch_for_stress()`, `_verify_stress_result()`, `_finish_stress()`
- Visual benchmark: `run_visual_benchmark()`, `format_bench_result()`, `run_bench_scenario()`

### Stress Content (`stress_content.rs`)

- `StressContent` struct
- `build_stress_content(scale)`
- `build_expected_block_bodies(content)`

### Backends (`backend/`, `piece_backend/`, `slot_backend/`)

- `SyncBackend` trait
- `PieceBackend`, `SlotBackend`
- `BackendKind`, `BackendStats`

### Public API Surface Used by Frontends

```rust
pub struct SingleTextApp {
    // State
    pub backend_kind: BackendKind,
    pub blocks: Vec<FencedBlock>,
    pub layout_mode: LayoutMode,
    pub source_text: String,
    pub block_texts: HashMap<String, String>,
    pub cursor_status: String,
    pub save_status: String,
    pub buffer_status: String,
    pub scan_note: String,
    pub structure_pending: bool,
    pub force_sync_editors: bool,
    pub focus_target_id: Option<String>,
    pub toast: Option<(String, Instant)>,
    pub direct_patches: u64,

    // Benchmark panel
    pub bench_panel_open: bool,
    pub bench_scenario: String,
    pub bench_tokens: usize,
    pub bench_output: String,
    pub bench_status: String,

    // Stress test
    pub stress_running: bool,
    pub stress_phase: u32,
    pub stress_step: usize,
    pub stress_kind_idx: usize,
    pub stress_content: Option<StressContent>,
    pub stress_results: Vec<String>,
    pub stress_timing: Vec<f64>,
}

impl SingleTextApp {
    pub fn new(initial_text: &str) -> Self;
    pub fn tick(&mut self, now: Instant) -> bool;
    pub fn apply_transaction(&mut self, start: usize, end: usize, text: &str, origin: EditOrigin, user: bool);
    pub fn fallback_diff(old_val: &str, new_val: &str) -> (usize, usize, String);
    pub fn switch_backend(&mut self, kind: BackendKind);
    pub fn sync_block_texts(&mut self);
    pub fn doc_length(&self) -> usize;
    pub fn stats(&self) -> BackendStats;
    pub fn append_block(&mut self);
    pub fn reset_document(&mut self);
    pub fn undo(&mut self);
    pub fn redo(&mut self);
    pub fn open_file(&mut self, path: &Path);
    pub fn save_to_file(&mut self, path: &Path);
    pub fn show_toast(&mut self, msg: &str);
    pub fn start_stress_test(&mut self, scale: usize);
    pub fn stress_tick(&mut self, now: Instant) -> bool;
    pub fn run_visual_benchmark(&mut self, scenario: &str, token_count: usize);
}
```

---

## 2. What the GPUI Frontend Must Implement

The GPUI frontend wraps `SingleTextApp` in a GPUI `Entity` and owns:
- Window creation and app lifecycle
- All GPUI widgets / layout
- Input subscriptions and diff routing
- Per-frame engine tick
- Stress test + benchmark panel UI

### 2.1 Already Implemented in GPUI

| Feature | File | Notes |
|---------|------|-------|
| `application()` + `WindowOptions` bootstrap | `gpui-frontend/src/main.rs:828` | Works |
| `SingleTextView` with `gpui::Render` | `gpui-frontend/src/main.rs:306` | Core render loop |
| Source `InputState` + change subscription | `gpui-frontend/src/main.rs:854` | Routes diffs to engine |
| Block input reconciliation | `gpui-frontend/src/main.rs:79` | Preserves focus on scan re-id |
| Block input building | `gpui-frontend/src/main.rs:245` | Creates `InputState` per block |
| Topbar: brand, new block, reset, save, open | `gpui-frontend/src/main.rs:584-673` | Missing stress + bench |
| Layout switcher (Source / Split / Blocks) | `gpui-frontend/src/main.rs:679-719` | Works |
| Backend toggle (Piece / Pump) | `gpui-frontend/src/main.rs:733-762` | Works |
| Status bar (chars, blocks, patches, buffer) | `gpui-frontend/src/main.rs:787-821` | Missing bench + stress info |
| Engine `tick()` per frame | `gpui-frontend/src/main.rs:312` | Fires scan/save/compact |

### 2.2 Missing in GPUI (Must Implement)

#### A. Stress Test Button + Status

**Goal:** Replicate eframe's `"▶ STRESS"` button and `bench_status` display.

1. **Topbar stress button**
   - Add a `Button` next to backend toggle in `SingleTextView::render()`
   - Label: `"▶ STRESS"`
   - Click handler: call `engine.update(|e, _| e.start_stress_test(2))`
   - Disabled when `engine.stress_running == true`

2. **Stress status indicator**
   - In status bar (`h_flex` around line 815), show `app.bench_status` when `stress_running` is true
   - Style with orange color while active, green when done

3. **Per-frame stress tick**
   - Already wired: `e.tick(std::time::Instant::now())` at line 313
   - `stress_tick()` advances phases; returns `true` when repaint is needed
   - Current code already does `ecx.notify()` + `cx.notify()` on repaint — keep this

#### B. Benchmark Panel UI

**Goal:** Mirror eframe's `draw_bench_panel()` with scenario selector, token count, run buttons, and scrolling output.

Add a new module or inline functions in `gpui-frontend/src/main.rs`:

```rust
fn draw_bench_panel(
    app: &mut SingleTextApp,
    window: &mut Window,
    cx: &mut Context<SingleTextView>,
) -> impl IntoElement;
```

**Required controls:**
- Scenario `ComboBox` / `Selectable` group: `"llm1"`, `"llm5"`, `"firehose"`, `"swap"`, `"typing"`
- Token count `Slider` or `DragValue` (`100..=50000`, bound to `app.bench_tokens`)
- Quick-run buttons: `"Run LLMx5"`, `"Run Firehose"`, `"Run Selected"`
- Scrollable output area rendering `app.bench_output`
- Panel open/close toggle tied to `app.bench_panel_open`

**Wiring:**
- On button click, call `app.run_visual_benchmark(scenario, tokens)`
- Benchmark runs inline (no background task) and mutates `app.bench_output` / `app.bench_status` directly

#### C. Editor Change Subscriptions (Source + Blocks)

The GPUI frontend already has these mostly wired. Verify and document:

- **Source editor:** subscribe to `InputEvent::Change`, compute `fallback_diff`, call `apply_transaction` with `EditOrigin::Source`
- **Block editor:** subscribe to `InputEvent::Change`, compute `fallback_diff`, call `apply_transaction` at `block.body_start + offset` with `EditOrigin::Block(id)`
- **Guard:** if `!block.mapping_valid`, do **not** apply; show toast + schedule scan instead

#### D. Toast Overlay

- Render when `app.toast.is_some()`
- Position: bottom center
- Auto-dismiss when `Instant::now() >= expiry`
- Style: dark background, accent border, monospace text

#### E. Backend Stats in Status Bar

- When `backend_kind == SyncPump`, show `ops {applied}/{ops}` using `app.stats()`
- Already partially present in eframe; missing in GPUI status bar

---

## 3. GPUI API Mapping from eframe

| Concept | eframe / egui | GPUI |
|---------|---------------|------|
| App context | `&mut egui::Context`, `ctx.input()` | `&mut Context<View>` |
| Repaint request | `ctx.request_repaint_after(Duration)` | `cx.notify()` on view or engine entity |
| Widget add | `ui.add(...)` | `.child(...)` in element tree |
| Button click | `if btn.clicked() { ... }` | `.on_click(move \|_event, _window, cx\| { ... })` |
| Text edit | `egui::TextEdit::multiline(&mut text)` | `Input::new(&input_state)` + `InputState` entity |
| Combo box | `egui::ComboBox::from_id_salt(...)` | Use `gpui_component::Selectable` or manual `h_flex` + click handlers |
| Scroll area | `egui::ScrollArea::both()` | `egui::ScrollArea` is egui-only; use `flex` + `overflow_hidden` or a dedicated scrollable container |
| Color | `Color32::from_rgb(r,g,b)` | `gpui::rgb(r, g, b)` or `Hsla` |
| Window | `ctx.show_viewport_immediate(...)` | `cx.open_window(WindowOptions { ... }, \|window, cx\| { ... })` |
| App run | `eframe::run_native(...)` | `gpui::application().run(\|cx\| { ... })` |
| Focus | implicit via `response.request_focus()` | `Focusable` trait + `window.focus(&handle, cx)` |
| Entity state | direct borrow `&mut app` | `engine.update(cx, \|e, _\| { ... })` or `engine.read(cx)` |
| Entity observe | N/A (egui is immediate mode) | `cx.subscribe(&entity, callback)` and `cx.observe(&entity, callback)` |
| Notify | implicit by re-running `draw()` | explicit `cx.notify()` re-renders observing views |

---

## 4. GPUI-Specific Patterns & Gotchas

### 4.1 Entity Borrowing

GPUI uses `Entity<T>` handles. Never hold an immutable borrow across a mutable operation.

```rust
// ✅ Snapshot first, then mutate
let (source_value, block_expected, force_sync): (String, Vec<...>, bool) = {
    let engine = self.engine.read(cx);
    (engine.source_text.clone(), ..., engine.force_sync_editors)
};
self.engine.update(cx, |e, _| e.force_sync_editors = false);

// ❌ Don't do this
let current = self.engine.read(cx).source_text.clone();
self.engine.update(cx, |e, _| e.source_text = current); // OK but avoid nested borrows
```

### 4.2 Subscriptions

- `cx.subscribe(&entity, callback)` fires on **any** state change of the entity
- Store the returned `Subscription` on the view struct or it will be dropped
- Callback signature: `move |_this, entity, event, cx| { ... }`
- Use `cx.read_entity(&entity, |val, _cx| val.value())` to read entity state inside callback

### 4.3 Observe vs Subscribe

- `cx.subscribe` — for entity content changes (e.g., `InputState` text changes)
- `cx.observe` — for entity lifecycle / state changes without consuming events (e.g., engine state changes that should re-render the view)

### 4.4 Focus

- Implement `gpui::Focusable` on views if you need focus handles
- Create focus handle: `editor.focus_handle(cx)`
- Focus element: `window.focus(&handle, cx)`
- Check focus: `handle.is_focused(window)`

### 4.5 Input Editors

- Use `gpui_component::input::InputState`
- Create with context: `cx.new(|cx| InputState::new(window, cx).code_editor("markdown").default_value(value))`
- Read value: `cx.read_entity(&input, |state, _| state.value().to_string())`
- Set value: `input.update(cx, |state, cx| state.set_value(new_text, window, cx))`
- The `code_editor("markdown")` hint is required for code-friendly behavior

### 4.6 Repaint Loop

- The GPUI frontend's `render()` calls `e.tick(...)` each frame
- `tick()` returns `bool` indicating if a repaint is needed
- On `true`, call `cx.notify()` to schedule the next frame
- Unlike eframe's `request_repaint_after`, GPUI repaints are event-driven

---

## 5. Step-by-Step GPUI Port Tasks

### Task 1: Add Stress Button to Topbar

In `SingleTextView::render()`, find where the backend toggle buttons end (around line 762). Add:

```rust
.child(
    Button::new("stress")
        .label("▶ STRESS")
        .primary() // or .color(Color32::WHITE) + custom fill
        .disabled(engine.stress_running)
        .on_click({
            let engine_entity = engine_entity.clone();
            move |_event, _window, cx| {
                engine_entity.update(cx, |e, _| e.start_stress_test(2));
                cx.notify();
            }
        }),
)
```

### Task 2: Add Benchmark Panel to Status Bar Area

Before the status bar `h_flex` (around line 787), add:

```rust
if app.stress_running || !app.bench_output.is_empty() {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(&app.bench_status)
                .monospace().strong().size(10.0)
                .color(Color32::from_rgb(0xff, 0x5b, 0x35)),
        );
    });
}
```

### Task 3: Implement Benchmark Panel Controls

After the blocks pane, before the status bar, render a collapsible `v_flex` when `app.bench_panel_open`:

- **Controls row:** scenario selector, token slider, quick-run buttons
- **Output row:** `ScrollArea` showing `app.bench_output`

Wire all buttons to `app.run_visual_benchmark()`.

### Task 4: Add Backend Stats to Status Bar

In the existing status bar `h_flex` (line 809), the eframe code conditionally shows pump stats. Port this:

```rust
if backend_stats.2 == BackendKind::SyncPump {
    format!("ops {}/{}", backend_stats.0, backend_stats.1)
} else {
    String::new()
}
```

### Task 5: Implement Toast Overlay

Render an overlay `div` when `app.toast.is_some()`. Use `window` bounds for positioning:

```rust
if let Some((msg, expiry)) = &app.toast {
    if Instant::now() < *expiry {
        // render toast
    }
}
```

Style it like eframe: dark bg, accent border, centered bottom.

### Task 6: Verify Block Editor Change Routing

The block editor subscription logic exists in `build_block_inputs()`. Ensure it:
- Skips edits when `!block.mapping_valid`
- Shows toast + schedules scan on invalid mapping
- Calls `apply_transaction` with `block.body_start + offset`
- Updates `app.block_texts` before applying

### Task 7: Verify Source Editor Change Routing

The source editor subscription exists in `main()`. Ensure it:
- Computes `fallback_diff` correctly
- Calls `apply_transaction` with direct offsets
- Updates `app.source_text` before applying

---

## 6. Code Mapping (eframe → GPUI)

### Topbar Actions

| egui (`ui.rs`) | GPUI (`main.rs`) | Status |
|----------------|------------------|--------|
| `Button::new("+ NEW BLOCK")` | `Button::new("new-block").label("+ NEW BLOCK")` | ✅ Done |
| `Button::new("RESET")` | `Button::new("reset").label("RESET")` | ✅ Done |
| `Button::new("SAVE AS")` | `Button::new("save-as").label("SAVE AS")` | ✅ Done |
| `Button::new("OPEN")` | `Button::new("open").label("OPEN")` | ✅ Done |
| Layout switcher | `layout-source`, `layout-split`, `layout-blocks` | ✅ Done |
| Backend toggle | `backend-piece`, `backend-slot` | ✅ Done |
| `Button::new("▶ STRESS")` | `Button::new("stress")` | ❌ Missing |
| `Button::new("Bench")` | `bench-toggle` + panel | ❌ Missing |

### Block Card

| egui | GPUI | Status |
|------|------|--------|
| `ui.label(format!("{:02}", idx+1))` | `gpui::div().child(format!("{:02}", idx+1))` | ✅ Done |
| Range string + color | Range string + color | ✅ Done |
| `TextEdit::multiline(&mut text)` | `Input::new(&input)` | ✅ Done |
| Cursor status from `TextEdit::load_state` | Not implemented | ❌ Missing (low priority) |

### Workspace

| egui | GPUI | Status |
|------|------|--------|
| `TopBottomPanel::top` | top-level `h_flex` in render | ✅ Done |
| `Split` layout | `h_flex` with two children | ✅ Done |
| `Source` layout | single source pane | ✅ Done |
| `Blocks` layout | single blocks pane | ✅ Done |

---

## 7. Testing Commands

```bash
# Build GPUI frontend
cd B:\eds\rust
cargo build -p singletext-gpui

# Run GPUI app
cargo run -p singletext-gpui

# Build eframe (reference)
cargo build -p singletext-eframe

# Run benchmark CLI
cargo run --bin benchmark -- --stress --scale 2

# Run core tests
cargo test -p singletext-core
```

---

## 8. Acceptance Criteria

The GPUI port is **feature complete** relative to eframe when:

1. `"▶ STRESS"` button appears in topbar and launches the 3-phase stress test
2. Stress test status is visible in the status bar during execution
3. `"Bench"` button opens/closes a benchmark panel
4. Benchmark panel has scenario selector, token count slider, and 3 quick-run buttons
5. Benchmark output scrolls and updates when a run completes
6. Backend stats (`ops app/drop`) appear in status bar when Pump backend is active
7. Toast notifications render and auto-dismiss
8. Per-block cursor status display works (optional)

---

## 9. Risk Areas

| Risk | Mitigation |
|------|-----------|
| `InputState` API drift (gpui `default_branch`) | Pin the exact version that compiles |
| `gpui_component` API differences | Check `Button::new(id)` → `.label()` chain |
| Focus handling in block reconcilation | Test that typing in block 0 never routes to block 1 after scan |
| Stress tick blocking GPUI thread | Consider `cx.spawn()` or `window.spawn()` if benchmarks take >100ms |
| ScrollPanel equivalent | Use `v_flex().overflow_y_scroll()` or wrap in a scrollable container |

---

## 10. Files to Modify

| File | Action |
|------|--------|
| `rust/gpui-frontend/src/main.rs` | **MODIFY** — add stress button, bench panel, toast, backend stats |
