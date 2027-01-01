# KV-cache highlighting — Python & Rust port notes

Companion to `js_70/KV_CACHE_HIGHLIGHT_PLAN.md`. The algorithm is unchanged;
this records what differed per language and what the port turned up.

## Status

| | Core logic | GUI wiring | Tests |
|---|---|---|---|
| **JS** | `js_70/src/kv-cache-tracker.js` | `<pre>` underlay behind the textarea | 128 |
| **Python** | `py_70/src/kv_cache_tracker.py` | `py_70/gui/kv_highlight.py`, Tk text tags | 30 |
| **Rust** | `rust_70/core/src/kv_cache.rs` | egui layouter, `eframe-frontend/src/ui.rs` | 13 |

**Cross-language parity verified**: all three produce identical
`(green_end, pink_start, dirty, cached_len, current_len, reusable)` on a shared
10-case corpus including append, undo, truncation, empty document, and an edit
at offset 0.

Per-message-card highlighting was deliberately skipped — it would fight the
Markdown and code highlighting in those views. Source panel only, so the
coordinate-rebasing trap from §4b of the plan never applies.

## Per-language notes

### Python — the `common_prefix_length` scan

A per-character Python loop is 10.99 ms over 200 k chars, which is too slow to
run on a status tick. Two mitigations, both measured:

- the `a == b` fast path from the reviewed design: **0.0002 ms** when nothing
  was edited (the common case) — a 55 000× win;
- a **bisect over slices** for the divergent case: each `a[:mid] == b[:mid]`
  comparison runs in C, so the worst case is **0.53 ms** instead of 10.99 ms —
  20× faster than the naive loop.

The bisect is only valid because "is a prefix" is monotone. It is fuzz-tested
against a plain scan over 2 000 random inputs (`test_common_prefix_matches_naive_loop_under_fuzz`).

### Python — Tk indices are `LINE.COLUMN`

The trap called out in the plan, now guarded by a test. `tag_add("kv_valid",
"1.0", f"1.{offset}")` silently clamps to the end of line 1 — a 3-line body
with a break at 20 would paint only 8 characters. The correct form is
`"1.0 + {n} chars"`.

`tests/test_kv_highlight.py` drives the controller against a stub `Text` widget
that resolves **both** index forms the way Tk does, so a regression back to the
naive form fails the suite (`test_stub_reproduces_the_tk_column_clamp` guards
the stub itself). Tk needs a display, and none is available headless, so the
stub is what makes this testable at all.

### Rust — UTF-8 boundaries

The only genuinely new concern. JS and Python index by code unit / code point,
but Rust slices by **byte**, and comparing raw bytes can stop mid-codepoint when
two multi-byte characters share a leading byte — `&text[..break]` would then
panic. `common_prefix_len` walks back to the nearest `is_char_boundary`, so the
result is always sliceable. Covered by `common_prefix_returns_a_char_boundary`
and `boundary_is_always_sliceable` (CJK and emoji).

### Rust — egui has no range styling

`TextEdit` styles the whole widget, so the highlight is built with a custom
`layouter` that emits two `LayoutJob` runs with different `background` colours.

Two details worth keeping:

- **egui 0.29 passes the layouter a `&str`**; 0.31+ passes `&dyn TextBuffer`.
  If the workspace bumps egui, this signature changes.
- The layouter **clamps the split index**. The document can shrink between
  `kv_boundary()` and the layout pass, and a stale index would panic; the guard
  falls back to unstyled text for that frame.

The status-bar label is computed *before* the `ui.horizontal_centered` closure
because `app` is borrowed mutably by `kv_boundary()` and only immutably inside.

## Two pre-existing bugs found

Both were in the uploaded sources before this feature; both are now fixed.

### 1. Text outside message spans was silently destroyed (all three languages)

Already documented in `js_70/README.md`. `ChatDocument` re-serialized only
parsed messages, dropping any prologue, inter-turn blank line, or trailing
text — and making `MessageBackend` disagree with `PieceBackend` and
`SlotBackend`, so switching backends could change the document.

Surfaced by the `append-is-not-a-break` KV test: appending past the last
message reported no text change because the appended text was being thrown
away. Fixed via `MessageRecord.trailing` + `ChatDocument.prologue` in all three.

### 2. `rust_70` parser was missing `Block.name` / `Block.unnamed`

`cargo test -p singletext-core` failed **2 of 4 explorer tests on the pristine
upload**, before any of my changes — verified by re-running against a clean
re-extraction of the zip.

The JS and Python parsers give each fenced block both a `title` (the fence info
string: `py`, `rust`) and a `name` (the line directly above the fence, which the
explorer uses as the file path). The Rust parser only had `title`, so
`find(|b| b.title == "src/a.py")` could never match — the path is in `name`.

`explorer/engine.rs` had been working around the gap with a `block_display_path`
helper that re-derives the name from raw text. Rather than patch the tests to
match the workaround, I closed the actual porting gap: added `name`/`unnamed`
plus `previous_block_name` / `is_bare_fence` to `chatml_parser.rs`, mirroring
the reference implementations, then pointed the two tests at `.name`.

**Result: 58/58 Rust tests pass**, up from 56/58 on the pristine upload.

## Verification performed

- `cargo test --workspace --exclude singletext-gpui` — 58 passed
- `cargo check -p singletext-eframe` — compiles clean (layouter signature,
  borrow checker, and all wiring verified against egui 0.29.1)
- `python3 -m pytest tests` — 123 passed
- `node src/run-tests.mjs` — 9 suites, all pass

`singletext-gpui` is excluded: GPUI needs system libraries not present in this
sandbox. The GPUI frontend has **not** been given the KV highlight — only
`eframe` has. Adding it means calling `app.kv_boundary()` and styling the
source `InputState` with the same two colours.
