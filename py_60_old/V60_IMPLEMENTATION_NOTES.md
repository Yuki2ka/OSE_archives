# v60 implementation notes

Implemented from `v60_implementation_plan.md` by copying the py57 GUI/tests and rewiring the document authority.

## Main architecture change

- Added `src/chat_document.py`.
  - `Message` is now the structured chat-history record: `id`, `role`, `content`, optional `blocks`, metadata.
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

## Block/link discovery

- Added `src/path_reference_parser.py` and integrated it into `src/chatml_parser.py` as `tree["files"]`.
- Generic standalone file links such as `docs/readme.md` are now discoverable without disk I/O.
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
