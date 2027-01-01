# Refactoring Plan: Option B — Message List as Thin Structural Index Over Piece/Slot

## Goal

Replace `MessageBackend` (message list as text serializer) with an architecture where:
- `PieceBackend` or `SlotBackend` remains the **single source of truth for text**
- `ChatDocument` becomes a **thin projection**: it holds `Vec<MessageRecord>` as structural truth (order, roles, stable IDs, metadata) and derives all absolute offsets from the backend on demand
- All edits — message-native, block-native, or raw source — flow **through the text backend**. The message list never writes text directly.

This eliminates the O(N) serialize/reparse tax in `MessageBackend::text()` and the hand-rolled `message_ranges`/`block_ranges` offset bookkeeping.

---

## Current State (brief)

- `SyncBackend` trait has 3 implementations: `PieceBackend`, `SlotBackend`, `MessageBackend`
- `MessageBackend` owns `ChatDocument`, which stores `Vec<MessageRecord>` with full `content: String` per message
- `ChatDocument::to_chatml()` rebuilds the entire document string from messages every call
- `apply_edit()` on `MessageBackend` serializes, edits, re-parses — O(N) per call
- `message_ranges` and `block_ranges` are HashMap caches manually shifted on every message edit — O(B)/O(M) per edit
- App layer falls back to `backend.text()` → parse → absolute `apply_transaction` for any backend that doesn't implement message-native trait methods
- Backend switching loses all message IDs because PieceTable/SlotBackend know nothing about messages

---

## Target Architecture

```
┌─────────────────────────────────────────────────────┐
│          PieceBackend or SlotBackend                 │
│   (single source of truth for all text)             │
│   - text(), length(), slice()                        │
│   - apply_edit(start, end, inserted)                 │
│   - scan() → Vec<FencedBlock>                        │
└──────────────────────┬──────────────────────────────┘
                       │ read / write
          ┌────────────▼──────────────────────────────┐
          │              ChatDocument                   │
          │   - messages: Vec<MessageRecord>           │
          │     (id, role, slot_id, metadata, trailing) │
          │   - revision: u64                          │
          │   - caches: chatml_tree, block_ranges      │
          │   - refresh(): re-parse from backend.text() │
          │   - All mutations call backend.apply_edit() │
          │     then refresh()                         │
          └────────────────────────────────────────────┘
                       │ provides
          ┌────────────▼──────────────────────────────┐
          │             SingleTextApp                   │
          │   - backend: Box<dyn SyncBackend>          │
          │   - chat_doc: ChatDocument                 │
          │   - All message ops go through chat_doc     │
          │   - All raw source ops go through backend   │
          └──────────────────────────────────────────────┘
```

### Key rules

1. **Text backend is the only writer.** ChatDocument never mutates message content directly. It computes absolute offsets and calls `backend.apply_edit()`.
2. **Message IDs are stable.** They are stored in the ChatML text (e.g., as a metadata comment inside each message) so they survive serialization and backend switches.
3. **Caches are purely derived.** `message_ranges` and `block_ranges` are rebuilt from scratch on `refresh()`, never manually shifted. O(B) rebuild is acceptable because structure changes are infrequent compared to keystrokes.
4. **Message-relative edits are the primary path.** The app calls `chat_doc.edit_message_content(id, ...)` which translates to absolute `backend.apply_edit(...)`. No more fallback parsing in the app layer.
5. **Backend stays swappable.** PieceTable and SlotBackend implement the full `SyncBackend` trait. ChatDocument works with any of them.

---

## Concrete Changes

### 1. Redesign `ChatDocument` as a backend projection

**New structure:**

```rust
pub struct ChatDocument {
    pub messages: Vec<MessageRecord>,
    pub revision: u64,
    pub stats: ChatDocumentStats,
    backend: &mut dyn SyncBackend,
    chatml_cache: Option<(u64, String)>,
    tree_cache: Option<(u64, Tree)>,
    block_ranges: HashMap<String, BlockRange>,
}
```

- Remove `raw_text`, `message_ranges`, `prologue`, `previous_tree`, `chatml_cache` fields that served as co-truths
- Add `backend: &mut dyn SyncBackend` (or `Box<&mut dyn SyncBackend>` — use a lifetime `'a`)
- `refresh()` calls `backend.text()`, parses ChatML, rebuilds `messages[]` and `block_ranges`, bumps internal cache revision
- `to_chatml()` delegates to `backend.text()`

**MessageRecord changes:**

```rust
pub struct MessageRecord {
    pub id: String,
    pub role: String,
    pub slot_id: String,         // stable across backend ops
    pub metadata: HashMap<String, String>,
    pub trailing: String,         // text between this message's END and next message's START
}
```

- Remove `content: String` — content lives in the backend
- Add `slot_id: String` — stable identifier for the slot/range containing this message's body

### 2. Implement `ChatDocument::refresh()`

```rust
pub fn refresh(&mut self) {
    let text = self.backend.text();
    let tree = parse_chatml(&text, None);
    // overlay stable message IDs from self.messages onto tree
    self.overlay_message_ids(&mut tree);
    // rebuild messages[] preserving slot_ids
    self.rebuild_messages(&tree, &text);
    self.rebuild_block_ranges(&tree);
    self.tree_cache = Some((self.backend_revision(), tree));
}
```

- `backend_revision()`: compose `backend` revision + `self.revision` into a cache key
- `rebuild_messages()`: parse tree, match to existing `self.messages` by stable ID, preserve `slot_id`
- If a message ID is missing from the new tree (e.g., deleted), remove it from `self.messages`

### 3. Message-native edit paths

**`edit_message_content(id, start, end, inserted)`:**

```rust
pub fn edit_message_content(&mut self, id: &str, start: usize, end: usize, inserted: &str) -> EditResult {
    // 1. Find message
    let idx = self.message_index(id);
    let slot_id = &self.messages[idx].slot_id;
    
    // 2. Compute absolute offsets
    let tree = self.ensure_tree();
    let Some(msg) = tree.messages.iter().find(|m| m.id == id) else { ... };
    let abs_start = msg.body_start + start;
    let abs_end = msg.body_start + end;
    
    // 3. Apply through backend
    let result = self.backend.apply_edit(abs_start, abs_end, inserted);
    
    // 4. Refresh projection
    self.revision += 1;
    self.refresh();
    
    result
}
```

**`edit_block_body(block_id, start, end, inserted)`:**

```rust
pub fn edit_block_body(&mut self, block_id: &str, start: usize, end: usize, inserted: &str) -> Option<EditResult> {
    let info = self.block_ranges.get(block_id)?.clone();
    let abs_start = info.message_body_start + start;
    let abs_end = info.message_body_start + end;
    let result = self.edit_message_content(&info.message_id, abs_start, abs_end, inserted);
    // block_ranges are rebuilt in refresh(), no manual shifting needed
    Some(result)
}
```

### 4. Structural edit paths

**`set_message_role(id, role)`:**

```rust
pub fn set_message_role(&mut self, id: &str, role: &str) -> bool {
    let idx = self.message_index(id);
    let tree = self.ensure_tree();
    let Some(msg) = tree.messages.iter().find(|m| m.id == id) else { return false; };
    let open_start = msg.open_start;
    let open_end = msg.open_end;
    let line = self.backend.slice(open_start, open_end);
    let new_open = format!("{}{}", START, role.trim());
    if line.trim() == new_open.trim() { return true; }
    self.backend.apply_edit(open_start, open_end, &new_open);
    self.messages[idx].role = role.trim().to_string();
    self.revision += 1;
    self.refresh();
    true
}
```

**`move_message(id, direction)`:**

```rust
pub fn move_message(&mut self, id: &str, direction: isize) -> bool {
    let tree = self.ensure_tree();
    let idx = tree.messages.iter().position(|m| m.id == id)?;
    let other = (idx as isize + direction) as usize;
    if other >= tree.messages.len() { return false; }
    
    let first = &tree.messages[idx.min(other)];
    let second = &tree.messages[other.max(idx)];
    
    // Swap the two message byte ranges in the flat text
    let a_start = first.open_start;
    let a_end = first.close_end.unwrap_or(first.body_end);
    let b_start = second.open_start;
    let b_end = second.close_end.unwrap_or(second.body_end);
    
    let between = self.backend.slice(a_end, b_start);
    let swapped = format!("{}{}{}", self.backend.slice(b_start, b_end), between, self.backend.slice(a_start, a_end));
    
    self.backend.apply_edit(a_start, b_end, &swapped);
    self.revision += 1;
    self.refresh();
    true
}
```

**`delete_message(id)`:**

```rust
pub fn delete_message(&mut self, id: &str) -> bool {
    let tree = self.ensure_tree();
    let Some(msg) = tree.messages.iter().find(|m| m.id == id) else { return false; };
    let start = msg.open_start;
    let mut end = msg.close_end.unwrap_or(msg.body_end);
    // consume trailing newlines
    while end < self.backend.length() && self.backend.slice(end, end+1) == "\n" {
        end += 1;
    }
    self.backend.apply_edit(start, end, "");
    self.messages.retain(|m| m.id != id);
    self.revision += 1;
    self.refresh();
    true
}
```

### 5. Raw text edit fallback (`apply_chatml_edit`)

This is the entry point for source-panel edits that may cross message boundaries:

```rust
pub fn apply_chatml_edit(&mut self, start: usize, end: usize, inserted: &str) -> EditResult {
    let tree = self.ensure_tree();
    if let Some((message_id, body_start)) = self.message_for_abs_range(tree, start, end) {
        // Edit is contained within one message body — use message-native path
        return self.edit_message_content(&message_id, start - body_start, end - body_start, inserted);
    }
    // Cross-message or structural edit — raw backend edit, then full refresh
    let result = self.backend.apply_edit(start, end, inserted);
    self.revision += 1;
    self.refresh();
    result
}
```

### 6. Stable message IDs in text

- During `refresh()`, when rebuilding `messages[]`, each `MessageRecord.id` is written into the ChatML text as a metadata comment on the first line of the message body:
  ```
  <|im_start|>user
  # id: m:user:1
  Hello
  <|im_end|>
  ```
- When parsing, `overlay_message_ids` restores the stable IDs from the text
- When `reset_chatml` is called (initial load), `ensure_unique_message_ids()` assigns sequential IDs
- IDs survive backend switches because they travel inside the text

### 7. Implement message-native trait methods on PieceBackend and SlotBackend

Currently these return `None`/`false`. For Option B, the app calls `backend.edit_message_content()` first. If Piece/Slot return `None`, the app currently falls back to parsing. We should instead make Piece/Slot implement the full set:

**SlotBackend:**
- `edit_message_content(id, start, end, inserted)`: map `id` to `slot_id` via `ChatDocument`'s `slot_id` field, call `self.model.splice_content(slot_id, start, end-start, inserted)`
- `set_message_role(id, role)`: update slot's `role` and `open_line`
- `move_message(id, direction)`: swap slot order in `self.model.order`
- `delete_message(id)`: remove slot from model

**PieceBackend:**
- Same methods, but map `id` → absolute byte range (PieceBackend doesn't have slots), call `self.model.replace(start, end, inserted)` or equivalent

This keeps the backend trait fully expressive and removes the need for app-layer fallbacks.

### 8. Update `SingleTextApp`

**Field changes:**

```rust
pub struct SingleTextApp {
    pub backend: Box<dyn SyncBackend>,
    pub chat_doc: ChatDocument,        // NEW: structural projection
    pub backend_kind: BackendKind,
    pub blocks: Vec<FencedBlock>,
    pub revision: u64,
    // ... rest unchanged
}
```

- `backend_kind` stays on `SingleTextApp`
- `blocks`, `source_text`, `block_texts` continue to be derived from `backend`

**Edit flow changes:**

- `apply_message_body_edit()` → call `self.chat_doc.edit_message_content()` directly (no more `if backend.edit_message_content().is_some()` fallback)
- `apply_block_body_edit()` → call `self.chat_doc.edit_block_body()` directly
- `move_message()`, `delete_message()`, `cycle_message_role()` → call `self.chat_doc` methods directly
- `append_chat_message_with_id()` → call `self.chat_doc.append_message(role, content)` which serializes a new ChatML message and calls `backend.apply_edit(...)` to append it
- `apply_transaction()` remains for raw source edits, but after calling `backend.apply_edit()`, call `self.chat_doc.refresh()`
- `switch_backend()`: serialize current text, create new backend, call `self.chat_doc = ChatDocument::new(&mut new_backend)` — message IDs are preserved because they're in the text

**Sync after mutations:**

Replace `after_backend_mutation()` with a unified `after_mutation()` that:
1. `self.backend.drain_pump()`
2. `self.chat_doc.refresh()`
3. `self.blocks = self.backend.scan()`
4. `self.sync_block_texts()`
5. `self.schedule_save()`

### 9. Update benchmarks and tests

- Keep `test_sync_backends.rs` unchanged — it tests backend.text() / scan() / apply_edit() and should pass for PieceTable and SyncPump
- Update `test_chat_document.rs` to test `ChatDocument` as a projection:
  - Create `PieceBackend`, wrap in `ChatDocument`
  - Verify `edit_message_content` works without serializing
  - Verify `move_message` preserves IDs
  - Verify `delete_message` updates text correctly
  - Verify backend switching preserves IDs
- Update `MessageBackend` tests to use the new `ChatDocument::from_backend(&mut backend)` constructor
- Update benchmark (`benchmark.rs`) to measure message-native ops directly, not only generic `apply_edit`

---

## Data Flow

### Keystroke in block body

```
Block UI → app.apply_block_body_edit(block_id, start, end, text)
    → chat_doc.edit_block_body(block_id, start, end, text)
    → chat_doc.edit_message_content(message_id, body_start+start, body_start+end, text)
    → backend.apply_edit(abs_start, abs_end, text)
    → chat_doc.refresh()  // rebuild block_ranges from new text
    → app.blocks = backend.scan()
```

### LLM streaming append

```
LLM delta → app.apply_generation_delta(request_id, text)
    → backend.edit_message_content(message_id, len, len, text)
    → chat_doc.refresh()
    → app.blocks = backend.scan()
```

### Raw source edit

```
Source UI → app.apply_transaction(start, end, text)
    → backend.apply_edit(start, end, text)
    → chat_doc.refresh()
    → app.blocks = backend.scan()
```

### Backend switch

```
app.switch_backend(kind)
    → cur_text = backend.text()
    → new_backend = Backend::new(&cur_text)
    → chat_doc = ChatDocument::from_backend(&mut new_backend)
    → message IDs preserved because they are embedded in cur_text
```

---

## Failure Modes

| Failure | Mitigation |
|---|---|
| Backend text changes outside ChatDocument (external file edit) | ChatDocument marks itself dirty on any backend mutation; `refresh()` is cheap relative to edit ops. If external edit suspected, caller invokes `chat_doc.force_refresh()`. |
| Message ID collision on reset | `ensure_unique_message_ids()` runs after every `reset_chatml()`. IDs are scoped to document, not global. |
| Block range stale between `refresh()` calls | All UI reads go through `chat_doc.block_ranges` which is only valid after `refresh()`. App never reads it unrefreshed. |
| SlotBackend backpressure drops edit | `apply_edit` returns `ok: false`. ChatDocument propagates the `EditResult` up. App shows drop feedback. |
| PieceBackend treap degenerate on pathological inserts | Existing PieceBackend handles this; not a new risk. |
| Backend switch loses trailing whitespace between messages | `trailing` is stored per-message in `MessageRecord`. On `from_backend()`, `reset_chatml()` extracts trailing from text and stores it. |

---

## Validation

1. **Unit tests:**
   - `ChatDocument::edit_message_content` does not call `to_chatml()`
   - `ChatDocument::refresh()` produces identical `messages[]` before and after a no-op
   - `move_message` preserves all message IDs
   - `delete_message` removes the correct byte range from backend
   - Backend switch preserves IDs
   - `apply_chatml_edit` contained-in-message path delegates to `edit_message_content`
   - `apply_chatml_edit` cross-message path delegates to `backend.apply_edit`

2. **Integration tests:**
   - Existing `test_sync_backends.rs` passes unchanged for PieceTable and SyncPump
   - End-to-end: type in block body → source panel updates → message list updates
   - End-to-end: move message → block body edits still work at new position
   - End-to-end: switch backend → message IDs stable, text identical

3. **Benchmark updates:**
   - Add scenario: message-native append (LLM streaming)
   - Add scenario: message-native edit (block body typing)
   - Compare PieceTable vs SyncPump on same workload
   - Verify MessageBackend path is removed from benchmark

---

## Out of Scope

- PieceTable native `edit_message_content` implementation (PieceBackend remains flat-text; message-native path works through absolute offsets)
- Explorer engine refactor (it uses `backend.text()` directly, which is unchanged)
- Console bridge refactor (unchanged)
- New UI panels or features
- Performance optimization of `refresh()` (acceptable O(N) on structure changes)

---

## Rollout Order

1. **Add `ChatDocument::from_backend(&mut dyn SyncBackend)` constructor** — no app changes, just the new projection type
2. **Implement `refresh()` and `to_chatml()`** — verify round-trip with existing tests
3. **Implement message-native edit paths** (`edit_message_content`, `edit_block_body`, `set_message_role`, `move_message`, `delete_message`)
4. **Implement `apply_chatml_edit` fallback** in ChatDocument
5. **Add stable ID embedding in ChatML text** (metadata comment line)
6. **Implement trait methods on PieceBackend/SlotBackend** for message-native ops
7. **Update `SingleTextApp` to use `chat_doc`** for all message ops
8. **Update tests and benchmarks**
9. **Remove `MessageBackend`** (or keep as deprecated wrapper around `ChatDocument::from_backend`)
