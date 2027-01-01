# rust60 implementation notes

Ported the v60 message-first refactor to the Rust project from `rust_56.zip.txt`.

## Scope

GPUI is intentionally skipped for now because it is heavy.  The workspace now includes:

```toml
members = ["core", "eframe-frontend"]
```

The `gpui-frontend/` folder is left in the tree for future work, but it is no longer a default workspace member.

## Core architecture

Added `core/src/chat_document.rs`:

- `MessageRecord`
  - `id`
  - `role`
  - `content`
  - `blocks`
  - `metadata`
- `ChatDocument`
  - owns `Vec<MessageRecord>` as the primary model;
  - serializes to ChatML as a view;
  - lazily parses ChatML/tree projections;
  - maintains cached message and block body ranges;
  - supports direct message and block-body edits.
- `MessageBackend`
  - implements the existing `SyncBackend` trait;
  - preserves compatibility with explorer, app state, benchmarks, and tests;
  - adds message-native operations:
    - `edit_message_content`
    - `edit_block_body`
    - `set_message_role`
    - `move_message`
    - `delete_message`

## Backend trait changes

Updated `core/src/backend.rs`:

- Added `BackendKind::MessageStore`.
- Added optional message-native methods to `SyncBackend` with default no-op/fallback behavior:
  - `edit_message_content(...) -> Option<EditResult>`
  - `edit_block_body(...) -> Option<EditResult>`
  - `set_message_role(...) -> bool`
  - `move_message(...) -> bool`
  - `delete_message(...) -> bool`

Legacy `PieceBackend` and `SlotBackend` continue to work as full-document text backends.

## App integration

Updated `core/src/app.rs`:

- Default backend is now `MessageStore`.
- Backend switching supports:
  - `MessageStore`
  - `PieceTable`
  - `SyncPump`
- Message role/move/delete use message-native operations when the active backend supports them.
- Added helper methods for direct message/block body edits.
- Visual benchmark now includes all three backends.

Updated `eframe-frontend/src/ui.rs`:

- Backend toggle now has `Msg`, `Piece`, and `Pump` buttons.

## Benchmarks

Updated core benchmark binaries to know about `MessageStore`:

- `core/src/bin/benchmark.rs`
- `core/src/bin/system_benchmark_v2.rs`

Some existing benchmark paths still compare Piece/Slot explicitly where they are testing legacy queue/backpressure behavior; the system/stress paths now include MessageStore where appropriate.

## Tests

Added:

- `core/tests/test_chat_document.rs`

This verifies:

- `MessageBackend` parses ChatML into `MessageRecord[]`;
- message edits mutate `Message.content` and do not force immediate tree parse;
- block-body edits write back into the owning message;
- role/move/delete preserve message IDs.

Existing tests are left in place.

## Validation note

The sandbox currently has no Rust toolchain installed (`cargo` / `rustc` unavailable), so I could not run `cargo test`.  The intended validation command is:

```bash
cd rust60
cargo test -p singletext-core
```

and for the non-GPUI workspace:

```bash
cargo test --workspace
```
