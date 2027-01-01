# js60 implementation notes

Applied the same v60-style refactor to the JS project copied from `js_55.zip.txt`.

## Architecture

Added `src/chat-document.js`:

- `MessageRecord` stores `id`, `role`, `content`, `blocks`, and metadata.
- `ChatDocument` owns `MessageRecord[]` as the primary model.
- ChatML is now a serializer/view for the new `MessageBackend`.
- `MessageBackend` preserves the existing JS backend interface:
  - `reset(text)`
  - `text()`
  - `scan()`
  - `applyEdit(edit)`
  - `flush()`
  - plus message-native methods:
    - `editMessageContent(messageId, start, end, inserted)`
    - `editBlockBody(blockId, start, end, inserted)`
    - `setMessageRole(messageId, role)`
    - `moveMessage(messageId, direction)`
    - `deleteMessage(messageId)`

Important note: this mirrors the current Python v60 direction. It adds `MessageStore` as a message-native backend and keeps `PieceTable` / `SyncPump` as legacy full-ChatML text backends. It is not yet a deeper architecture where Piece/Slot are per-message internal sync engines. Because Chrome/V8 strings are already very fast, that deeper optimization may be unnecessary unless testing shows very large single-message/block workloads need it.

## GUI changes

Updated `index.html` and `src/app.js`:

- Added a `MessageStore` backend button.
- Made `MessageStore` the default backend.
- Source, message cards, block cards, and explorer remain the same user experience.
- Role cycle / move / delete now use message-native operations when available.
- Message editor typing uses `editMessageContent()` when available.
- Block editor typing uses `editBlockBody()` when available.
- Hidden panels are skipped during render/sync.
- When a hidden panel is shown again, render is refreshed on demand.

## Benchmark changes

The GUI benchmark now runs all three backends:

- `MessageStore`
- `PieceTable`
- `SyncPump`

It reports:

- parsed message/block counts,
- rendered card counts or `skipped` for hidden panels,
- MessageStore parse/serialize counters.

The benchmark button text is now:

```text
RUN SYSTEM BENCHMARK (ALL)
```

## Tests

Added `src/test-chat-document.mjs`.

Updated `src/test-backends.mjs` to include `MessageBackend` alongside PieceTable and SyncPump.

Validated with:

```bash
node src/test-chat-document.mjs
node src/test-backends.mjs
node src/test-explorer.mjs
node src/test-unicode-backends.mjs
```

Current result:

- MessageBackend test: pass
- backend parity smoke: pass for MessageStore, PieceTable, SyncPump
- explorer tests: 87 passed
- unicode backend tests: 58 passed

## 2026-07-27 polish pass

Aligned JS behavior more closely with py60:

- Message cards no longer own media preview/editor widgets.
- Media references are rendered as cards in the Blocks panel, like py60 image/audio cards.
- Media preview rendering is keyed and only reruns when the source changes, reducing blink/flicker during normal message edits.
- Message cards keep stable keyed DOM nodes and avoid media-container rebuilds on each render.
- Blocks-panel benchmark counting now counts only code block cards, not media cards.

Also fixed py60-side issues in the sibling project:

- Explorer reload now uses a generation token so stale queued insert batches from an old working root cannot repopulate the tree after choosing a new folder.
- Inline image status now reports `blake2b_16` instead of the old `sha256_16` attribute name.
