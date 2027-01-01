# v60 implementation notes

Implemented from `v60_implementation_plan.md` by copying the py57 GUI/tests and rewiring the document authority.

## Important architecture clarification

Current py60 has a **message-native authority** plus legacy text backends:

```text
Message[] / ChatDocument  ← source of truth for the default backend
        │
        ├─ ChatML serializer/view
        ├─ message-card projection
        ├─ block-card projection
        └─ explorer/file projection

Legacy PieceTable / SyncPump backends are still available as full-ChatML text backends
for comparison and compatibility.
```

So this implementation is **not yet** the exact architecture where `Message[]` is the authority and both PieceTable/Slot are alternative internal message↔block synchronization engines. Instead, `MessageBackend` is a third/native path optimized for the planned v60 use cases.

Why this is still useful:

- Editing a message body mutates only that `Message.content`.
- Editing a block body uses cached block→message relative ranges and mutates the same `Message.content`.
- ChatML parsing and other projections are lazy/debounced.
- Hidden panels are skipped.

Expected performance shape:

- Many messages, moderate message size, hidden panels: `MessageBackend` should be faster than global text PieceTable/Slot because work is scoped to one message and no full ChatML reparse is needed per keystroke.
- One extremely large message/block: a persistent piece-table-per-message backend may eventually beat plain Python string splicing.
- A future stricter version can add `MessageSyncBackend` implementations such as `Message+Piece` and `Message+Slot` while keeping the same `ChatDocument` API.

## Main architecture change

- Added `src/chat_document.py`.
  - `Message` is the structured chat-history record: `id`, `role`, `content`, optional `blocks`, metadata.
  - `ChatDocument` owns `Message[]` and lazily serializes it to ChatML.
  - `MessageBackend` exposes the old `text() / scan() / apply_edit()` protocol so existing projection, explorer, and GUI code can be reused.
  - Direct message/block edits mutate the relevant `Message.content` without reparsing the whole ChatML document per keystroke.
  - ChatML and JSON are serializers/views (`to_chatml()`, `to_json()`), not the primary model.

## Panel synchronization / optimization

- `gui/document_sync.py` now treats source, messages, blocks, and explorer as projections.
- Hidden panels are skipped during `_flush_projections()`.
- Message editor typing uses `backend.edit_message_content()` when available.
- Block editor typing uses `backend.edit_block_body()` when available.
- Expensive tree parsing is debounced and only done when a visible dependent panel needs it.
- Switching a panel back on triggers an on-demand refresh.

## Preserved GUI behavior

- Copied the py57 GUI and retained:
  - editable ChatML/source panel,
  - editable message cards,
  - role cycle / move up / move down / delete,
  - editable block cards,
  - explorer attach/sync behavior,
  - projections and file bindings,
  - media cards.
- Added `MessageStore` as the default backend in the top bar; legacy PieceTable/SyncPump remain available for comparison/benchmarks.

## Benchmark/stress updates

- GUI system benchmark now runs all available backends: `MessageStore`, `PieceTable`, and `SyncPump`.
- Benchmark output now reports when panels are intentionally hidden/skipped, plus MessageStore parse/serialize counters.
- Stress test now wraps the generated markdown in ChatML so message cards exist.
- Stress test now drives tree block IDs (the same IDs the block panel uses), so GUI textareas update instead of silently falling back to backend-only edits.
- Stress test forces visual refresh after each edit, so source/messages/blocks visibly change during the run.

## Block/link discovery

- Added `src/path_reference_parser.py` and integrated it into `src/chatml_parser.py` as `tree["files"]`.
- Generic standalone file links such as `docs/readme.md` are discoverable without disk I/O.
- The block panel renders generic file-link cards and can materialize a link into an editable fenced block.
- File path lines that already name a fenced code block are not duplicated as generic link cards.

## Tests

- Existing py57 tests are preserved.
- Added tests for:
  - message-first authority,
  - lazy/debounced parsing behavior,
  - direct block editing without tree reparses,
  - role/move/delete message operations,
  - ProjectionManager compatibility with `MessageBackend`,
  - generic file reference discovery.

Current result: `90 passed` with `python -m pytest -q`.

## 2026-07-27 bugfix pass

- Fixed inline image preview/status hash label: `ImageInfo` uses fast `blake2b_16`, not `sha256_16`.
- Fixed explorer refresh after changing project root: reload now uses a generation token so delayed batch inserts from the previous folder cannot repopulate stale rows after the new working folder is chosen.
- Project-root switching now forces explorer mode refresh and visible block/status refresh.
