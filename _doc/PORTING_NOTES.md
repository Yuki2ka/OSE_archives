# Porting experience: Explorer view (Python/Tk implementation → other targets)

Written after finishing the py_m2w explorer (engine + 4th pane, 81 tests green).
This is the distilled experience both the JS and Rust plans build on.

---

## 1. What worked — keep these decisions

### 1.1 Path-line-as-name is the whole linking model
The single most valuable decision. A file chunk is:

```
rel/path/to/file.py        ← plain text line
```` ```py ````
…content or signatures…
```` ``` ````
```

The parser already treats the line above a fence as the block `name`, so the
attachment key is simply `(message_id, display_path)`. It survives every
reparse, every backend switch, and app restarts. **No hidden markers, no
UI-only syntax, nothing to migrate.** All three ports share this because all
three share the same parser semantics.

### 1.2 Engine split: UI-free core + thin GUI glue
`ExplorerEngine` + `AttachmentStore` know nothing about Tk. All document
mutations go through `backend.apply_edit` (single text authority). That made
26 unit tests possible without a display server, and the GUI layer is ~300
lines of wiring. Do exactly this in JS (DOM-free engine, testable in Node)
and Rust (GUI-free crate module, plain `cargo test`).

### 1.3 The mode cycle contract
`full → signature → none → full`, where **none keeps the record**:
- message-relative anchor (`offset - bodyStart`), clamped on re-attach
- cached `full_text` (so a disk-deleted file still round-trips)
- `padded` flag (see pitfall 2.1)

Rapid clicking through the whole cycle is byte-exact. This is a *testable
invariant* — write the round-trip test first, it caught 2 real bugs.

### 1.4 Reconcile instead of erroring
On every parse flush, compare records against live blocks. A hand-deleted
chunk silently downgrades to `none` (link kept, anchor kept). Users edit the
source pane directly all the time; treating that as an error would be
constant friction.

### 1.5 Auto-sized fences
`fence_for(body)` returns a backtick run one longer than the longest run in
the body. Files containing markdown (this very file!) can't terminate their
own chunk early. Signature output additionally neutralizes 4+ backtick runs.

---

## 2. Pitfalls actually hit (each cost a debugging round)

### 2.1 The blank-separator ambiguity ("padded" flag)
Insertion adds `\n` before the chunk when the previous line is non-empty.
On deletion you *cannot* infer locally whether a preceding blank line was
yours or pre-existing — deleting it unconditionally ate the user's blank
line (empty-message test failed byte-exactness). **Fix: record
`padded: bool` at insert time; delete the separator only if you added it.**
Any port that recomputes the span from the document alone will hit this.

### 2.2 Trailing-newline fidelity
First test drafts expected `body == content.rstrip()`. Wrong instinct — the
chunk stores content verbatim including the trailing newline, and byte-exact
round-trip depends on it. Never normalize at the chunk boundary; normalize
(CRLF→LF) only once, at file read.

### 2.3 Unbind before delete
The disk-binding registry is keyed by *backend block id*, resolved by
scanning live blocks. If you delete the chunk first, the block is gone and
the binding leaks. **Order: resolve/unbind → then `apply_edit` the
deletion.** (Also added `unlink_by_path` as a safety net for hand-deleted
chunks.)

### 2.4 Bulk operations must re-parse between edits
Folder cycle = N sequential insert/delete edits. Every edit shifts all
offsets after it; block/message cards from the previous parse are stale.
Re-parse (or re-scan) after each chunk edit. It sounds slow; it isn't
(parser is linear and documents are chat-sized). Doing "one big batched
edit" instead is the premature optimization that corrupts documents.

### 2.5 Test-order coupling in smoke tests
Folder-cycle checks failed only because earlier checks left attachments
behind, making the folder aggregate `mixed` instead of `''`. Reset to a
known state ("CLEAR MSG", assert doc == base) before each scenario group.

### 2.6 Layout math hardcoded to pane count
The Tk GUI had sash placement written for exactly 2 and 3 panes; adding the
4th meant a rewrite. Generalize to N visible panes *before* adding the pane
(fraction list, iterate sashes). The JS grid version has the same smell:
`grid-template-columns` is switched on `count===1/2/3`.

### 2.7 Focus/caret discipline
Never rewrite the widget the user is typing in (existing rule in all three
GUIs — respect it in the explorer too: refresh mode cells and labels, but
only replace text through the normal projection flush path).

### 2.8 Protocol-marker safety (AGENTS.md)
Docs and tests must never contain the literal ChatML delimiters; build them
at runtime (`chr(60)+chr(124)…` / `String.fromCharCode` / `char` consts in
Rust) and run the two-char grep scan before finishing. Easy to forget in
*test fixtures* and *plan documents* specifically.

### 2.9 Cheap wins worth repeating
- `_LOADING_TAG` sentinel in *values*, not visible text → lazy tree can't
  be spoofed by a file literally named "...loading".
- Batched tree inserts (200/frame) keep the UI alive on big folders.
- Binary sniff = "NUL byte in first 8 KiB" — crude, sufficient.
- Signature-mode is skipped (cycle collapses to full→none) for unsupported
  extensions rather than showing "(no signatures)" noise.

---

## 3. Effort profile (for planning the other ports)

| Piece | Share of work | Notes |
|---|---|---|
| Engine + store + span math | ~35% | Most of the *thinking*; smallest LOC |
| Tests (unit + headless GUI) | ~30% | Round-trip tests found the real bugs |
| Tree UI (lazy, modes, hover) | ~20% | Mostly mechanical port from 2way_explorer |
| GUI wiring/refactors (layout, root switch, reset) | ~15% | Touchpoints multiply — grep for every place backend/root is replaced |

The engine and its tests are the transferable asset. The tree widget is
re-written per toolkit; don't try to share it.
