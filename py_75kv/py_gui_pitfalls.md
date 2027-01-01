# Historical GUI pitfalls

> **Current status:** The stale block-ID report below describes a prior render
> path that used `self.blocks`. Current `gui.py` renders and resolves block
> edits through its freshly parsed `self.tree`, and backend switching now
> explicitly materializes active projections before a new backend is created.
> See `GUI_AND_BACKEND_REVIEW.md` for the verified current behavior.

## stop sync from block to md until something type to md

The bug is in `_switch_backend` — it calls `_render_blocks()` using **stale `self.blocks`** from the previous backend. The new backend was just created and reset, but `self.blocks` still holds old block dicts with old IDs (e.g., `"block-1"` from PieceBackend vs `"s1"` from SlotBackend). When the user types in a block, `_process_block_input` calls `_sync_blocks()` (which refreshes to the new IDs), then searches for the old block ID — can't find it — returns early. No `apply_edit` happens, source never updates.

Typing in the source "fixes" it because `_flush_projections` detects the ID mismatch and does a full `_render_blocks()`.

Compare `_reset_document` (which works) vs `_switch_backend` (broken):

```python
# _reset_document — CORRECT
self._refresh_blocks_from_backend()  # syncs then renders

# _switch_backend — BROKEN  
self._render_blocks()  # renders stale self.blocks from old backend
```



**Root cause**: `_switch_backend` called `self._render_blocks()` directly, but `self.blocks` still held block dicts from the **previous** backend with **stale IDs** (e.g., `"block-1"` from PieceBackend vs `"s2"` from SlotBackend). The block textareas got created correctly (text read from the new backend), but their IDs didn't match the new backend's `scan()` output.

When the user typed in a block, `_process_block_input` called `_sync_blocks()` (which refreshed `self.blocks` to the new backend's IDs), then searched for the old stale ID — found nothing — returned early. No `apply_edit` was called, so the source never updated.

Typing in the source "fixed" it because `_flush_projections` detected the ID mismatch (`current_ids != self._prev_block_ids`) and triggered a full re-render with correct IDs.

**Fix**: `_refresh_blocks_from_backend()` instead of `_render_blocks()` — it calls `_sync_blocks()` first, so `self.blocks` is fresh before rendering. This matches what `_reset_document` already did correctly.


## gui not updated while stream print to it

### 1. Tkinter widget lifecycle during async callbacks
- **Problem**: `self.root.update()` runs pending `after()` callbacks, including `_flush_projections` → `_render_blocks` which destroys text widgets
- **Fix**: Move `self.root.update()` to after all widget access; add `winfo_exists()` guards

### 2. Block ID instability with slot backend
- **Problem**: Slot backend reconciliation can change block IDs, making captured `block_id` stale
- **Fix**: Re-resolve `self.blocks[0]["id"]` every tick instead of caching it

### 3. `model_edit_stream` is headless
- **Problem**: Using `model_edit_stream` for system benchmark doesn't drive the GUI — no real widget updates, no frame timing
- **Fix**: Port JS `runStreamSystem` — stream into actual block textareas via `after(0, tick)`

### 4. `buildTokens` vs `"x" * N`
- **Problem**: Streaming `"x"` characters doesn't test realistic GUI behavior (no newlines, no code structure)
- **Fix**: Use `buildTokens()` with realistic code snippets (same as JS)

### 6. Scenario dropdown missing stream/paste options
- **Problem**: Without "stream" and "paste" in the dropdown, system mode always defaults to "stream"
- **Fix**: Add both options to the `OptionMenu`