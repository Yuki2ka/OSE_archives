# Explorer View for py_m2w — Implementation Plan

> **STATUS (2026-07-25): IMPLEMENTED.** Phases 1–6 are done in one pass (no
> backward-compat constraints allowed a leaner architecture than planned).
> The engine lives in `src/explorer_engine.py` + `src/file_blocks.py`; the GUI
> got a 4th EXPLORER pane and generic N-pane sash layout. 81/81 tests pass,
> plus `tools/explorer_smoke.py` (19 headless GUI checks) and
> `tools/paste_smoke.py`. Remaining nice-to-haves: background walk for huge
> folders, drag-and-drop, ASCII-tree block.

Goal: port the file-explorer workflow of `dev_helper/new_file/2way_explorer.py` into the
py_m2w ChatML editor as a 4th panel ("EXPLORER"), so the user can browse the work-folder
root (plus externally linked files) and attach files to the **active message** by cycling
each file through `full → signature → none → full`, **without ever losing the link or its
position in the document**.

Per AGENTS.md, this document never spells out the raw ChatML delimiters; code always uses
`START` / `END` from `src.chatml_parser`.

---

## 0. What already works (verified 2026-07-25)

Ran `tools/paste_smoke.py` under Xvfb against the current `gui.py` (both requested checks
passed, plus one bonus):

| Check | Result |
|---|---|
| Paste ChatML into the source (TEXT) pane | **OK** — new message parsed, roles: system, user, assistant |
| Paste markdown (path line + fence) into a message editor | **OK** — text lands in backend, fence becomes a block card |
| Paste ChatML *inside a message editor* | **OK** — document re-splits into 4 messages, ids stay stable |

Key discovery that shapes the whole design:

> The explorer's markdown emit format (`rel/path.py` on its own line, then a fenced code
> block) is **already** what `chatml_parser.previous_block_name()` treats as the block's
> `name`. So a file attached as `relpath + fence` is rediscoverable after any reparse by
> `block.name == relpath`. No new syntax, no hidden markers — consistent with the AGENTS.md
> rule "no UI-only parsing rules".

Also verified: 55/55 existing tests pass.

---

## 1. Architecture decisions (read first)

### 1.1 Where a file's content goes
A file attached in `full` or `signature` mode becomes a normal ChatML block inside the
target message body:

```
<one blank line>
rel/path/to/file.py
```` ```py ````
…content or signatures…
```` ``` ````
```

- One block per file per message (attaching the same file twice to the same message is a
  no-op that just re-cycles its mode).
- `rel/path` is relative to `working_root`; externally linked files use their absolute
  path as the name line (same rule `_block_header_label` already uses for display).

### 1.2 The mode cycle and why "none" must not lose the link
Explorer semantics (from `2way_explorer.py`): click the mode cell to cycle
`'' → open → signature → ''`. In py_m2w the natural cycle for an *attached* file is:

```
full ──▶ signature ──▶ none ──▶ full ──▶ …
```

- **full → signature**: implemented as a *projection*, not a text swap we invent:
  reuse `ProjectionManager.apply(block_id, ProjectionType.SIGNATURES)`. The manager
  already stores the original in `OriginalsStore`, so signature mode is losslessly
  reversible and survives restarts (state dir already persists originals).
- **signature → none**: first `ProjectionManager.restore(block_id)` (back to full form in
  the originals store), then delete the whole chunk (name line + fence + surrounding
  blank line) from the source via one `backend.apply_edit`. Before deleting, record an
  **anchor** in the attachment registry (see 1.3): `(message_id, offset_from_bodyStart,
  original_digest)`. The content itself does not need to be cached for root files — it is
  re-read from disk on re-attach (that *is* the explorer semantics: the file is the
  source of truth) — but we keep the last document text in the registry too, so a file
  deleted on disk can still round-trip.
- **none → full**: re-insert at the stored anchor (clamped to the current body length of
  the same `message_id`), re-link the binding.

Because message ids are stable across reparses (`role|ordinal → id` map in the parser),
and the anchor is stored relative to `bodyStart` of a message id — not as an absolute
document offset — the position survives edits elsewhere in the document. Edits *inside*
the target message while the file is in `none` mode shift the anchor; we clamp rather
than track per-keystroke (cheap, and "several fast clicks in a cycle" is the primary
scenario the user described — in that scenario nothing else changes, so the round-trip is
byte-exact; a test asserts this).

### 1.3 ExplorerAttachments registry (new, small)
`src/explorer_attachments.py` — the one new piece of state, persisted at
`.singletext/explorer-attachments.json` (atomic write, like `_atomic_write_json` in the
explorer). One record per (file, message):

```json
{
  "path": "src/scanner.py",          // normalized, relative to root when possible
  "message_id": "m:user:0",
  "mode": "full",                     // full | signature | none
  "anchor": 123,                      // offset from message bodyStart; used when mode=none
  "last_text": "…",                   // last emitted chunk, for disk-deleted round-trip
  "digest": "sha256…"
}
```

Block rediscovery after any reparse: find the block whose `name == path` inside
`message_id`. That's the *only* lookup key; we never store absolute offsets long-term.

### 1.4 File ↔ block binding
When attaching in `full` mode, also register the block in `FileSystemRegistry` — but the
registry's `link_to_file` currently *writes doc → disk*. Add a small
`bind_existing(block_id, path)` (registry + `ProjectionManager.import_file_as_block`
helper) that reads *disk → doc* and records the digest without writing. This gives us,
for free:
- `FILES` button / `poll_file_changes()` starts reporting external edits to attached
  files (reload prompt already exists in the GUI);
- the SYNC button works in the other direction if the user edits the block body.

### 1.5 Active message targeting
- Track `self.active_message_id`: set on `<FocusIn>` of any message editor **and** on
  plain click of a message card header; highlight the active card border
  (`highlightbackground` accent color) so the target is always visible.
- Insertion point: if the message editor has focus/an insertion cursor, insert the chunk
  at the cursor (snapped to a line boundary, never inside an existing fence — snap to the
  end of the enclosing block if the cursor is inside one); otherwise append at the end of
  the message body.
- Fallbacks: no active message → last message; empty document → status-bar warning
  "click a message first" (do not silently create messages).

---

## 2. Step-by-step phases

Each phase is independently shippable and ends with tests + the AGENTS.md marker scan
(`needle` grep must stay clean).

### Phase 1 — Port the pure helpers (no UI)
1. Copy from the explorer project into `py_m2w/src/`, dropping their module-level
   settings in favor of one `src/explorer_settings.py` dataclass:
   - `text_utils.py` (LF normalization, tabs, `PRESERVE_SPACE_EXTS`);
   - `signature_extractor.py` (all language extractors, `extract_signatures`);
   - new `file_blocks.py`: `lang_for_ext()`, `format_file_block(rel_path, content)`
     (markdown format only — the `======` legacy format is not needed here),
     `read_file_normalized(path)`, binary detection, and `chunk_span(text, block)` that
     computes the full deletable span (name line + fence + separator blank line) from a
     parsed block.
2. Tests: `tests/test_file_blocks.py`, `tests/test_signature_extractor.py`
   (fixture files per language; signature extraction is regex-heavy — lock in behavior).

### Phase 2 — Explorer panel UI (browse only)
1. Add `"explorer"` to panels: toggle button in the top bar, pane in the PanedWindow
   (leftmost), include in `_apply_panel_layout` / sash math (`_last_fracs` gets a 4th
   entry).
2. `ttk.Treeview` with one extra column `mode`; port from `2way_explorer.py`:
   - lazy population with the `_LOADING_TAG` sentinel row + `on_expand`;
   - batched inserts (`_insert_tree_batch`, 200/batch via `after`) so huge folders don't
     freeze Tk;
   - hover highlight tags, mode background tags (full / signature / mixed `…`);
   - root = `self.working_root`; `SET FOLDER` already exists → hook it to reload the
     tree; add a small refresh button (`⟳`) for disk changes.
3. Skip (not needed for v1): gitignore filtering, perf JSONL logging, DnD, the
   "To Files" reverse direction (py_m2w's projections/bindings already cover it).
4. Test: headless Xvfb smoke test that loads a temp tree, expands lazily, and checks the
   sentinel logic.

### Phase 3 — Active-message tracking
1. `active_message_id` + card highlight + status line ("target: user #2").
2. Keep it valid across `_render_messages()` (re-apply highlight by id; clear if the id
   vanished).
3. Test: focus simulation sets/clears the id; renders keep it.

### Phase 4 — Attach engine (the core)
1. `src/explorer_attachments.py` (registry from 1.3) + wiring in the GUI:
   `_explorer_cycle(path)` implements `full → signature → none → full` exactly as in
   section 1.2, all document changes flowing through `backend.apply_edit` (never widget
   text surgery — Editor invariants in AGENTS.md).
2. Add `ProjectionManager.import_file_as_block` / `FileSystemRegistry.bind_existing`
   (disk → doc, digest recorded, no write).
3. Rediscovery: after every `_flush_projections`, reconcile the registry against
   `tree.blocks` by `(message_id, name)`; if the user hand-deleted a chunk, downgrade the
   record to `none` (anchor = old position) instead of erroring.
4. Mode cell click in the tree cycles; also select-file + keyboard `space` cycles.
5. **Round-trip tests (the user's key requirement):**
   - `full → signature → none → full → signature → none` rapid cycle ends byte-identical
     to the first `full` state and at the same offset;
   - cycle survives an unrelated edit in *another* message;
   - cycle survives an edit in the *same* message before the anchor (clamped, still
     inside the right message);
   - projection originals survive a simulated app restart (state files reloaded).

### Phase 5 — Folder modes & bulk actions
1. Folder mode cell = aggregate of children (`open`/`signature`/`…` mixed), computed
   bottom-up exactly like `_update_folder_mode` / `_trigger_parent_update` in the
   explorer (O(direct children), bubbles up via `after(0)`).
2. Clicking a folder's mode cell cycles **all files under it**: `os.walk` in a background
   thread (port the `_run_cancellable` pattern + cancel button in the status bar), then
   apply as one batched sequence of attach/detach operations on the Tk thread, biggest
   spans first (or recompute offsets between edits — simplest correct option since every
   edit goes through the backend and we re-parse between chunks).
3. Binary files: never attach content; show greyed-out; signature mode only for supported
   extensions, otherwise skip with a status note.
4. Tests: folder aggregate label; bulk attach of a small tree; cancellation mid-walk.

### Phase 6 — Linked (external) files section
1. A second top-level tree node `LINKED FILES` listing `FileSystemRegistry` bindings that
   resolve outside `working_root` (and bindings whose file is missing → red tag).
2. Same mode cycling applies; name line uses the absolute path.
3. `_check_file_changes` (FILES button) already prompts to reload; after reload, refresh
   tree row tags (stale/dirty indicator when block digest ≠ disk digest).

### Phase 7 — Persistence & polish
1. Persist per-root explorer state in `.singletext/explorer-state.json` (expanded nodes,
   modes for not-yet-attached selections), debounced save (500 ms) + flush on close —
   port `ActionManager`'s debounce/compaction only if profiling shows the JSON getting
   big; start with the flat form.
2. Optional niceties, in priority order: double-click opens the file with the OS;
   "attach ASCII tree" button (reuses `generate_ascii_tree` port) that inserts a plain
   fenced `text` block with the tree of currently attached files; drag-and-drop attach.
3. Final gate: full test suite, Xvfb GUI smoke, and the AGENTS.md scan:
   `needle="$(printf '\074')$(printf '\174')"; ! grep -R -n -I --exclude-dir=.git -- "$needle" .`

---

## 3. Risks / open points

- **Anchor drift while `none` + heavy editing in the same message**: we clamp instead of
  shifting per keystroke. If this proves annoying, upgrade the anchor to
  "offset + 16 chars of context before/after" and re-locate by context match first,
  clamp second (cheap to add later; registry format already allows extra fields).
- **Signature projection round-trip**: `SIGNATURES` merge rejects edited signature text
  it can't merge back (`ProjectionMergeConflict`). Explorer cycling always goes through
  `restore()` first, so cycling itself can't hit the conflict; only manual edits to a
  signature block can, and the existing dialog already covers that.
- **Message deleted while file is `none`**: registry entry keeps `message_id`; if it
  no longer exists at re-attach time, fall back to the current active message and say so
  in the status bar.
- **Same file in two messages**: allowed, keyed by (path, message_id); the tree's mode
  cell shows the mode for the *active* message's attachment and `…` if others differ.

## 4. File map (what gets created/touched)

| File | Change |
|---|---|
| `src/text_utils.py` | new (port) |
| `src/signature_extractor.py` | new (port) |
| `src/file_blocks.py` | new |
| `src/explorer_attachments.py` | new |
| `src/explorer_settings.py` | new |
| `src/file_system_registry.py` | + `bind_existing` |
| `src/projection_manager.py` | + `import_file_as_block` |
| `gui.py` | 4th panel, tree, active-message tracking, cycle wiring |
| `tests/test_file_blocks.py` etc. | new |
| `tools/paste_smoke.py` | added now (Phase 0 verification, reusable in CI) |
