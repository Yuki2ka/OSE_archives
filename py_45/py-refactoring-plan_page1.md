# Refactoring Plan


├── src/                     # untouched
├── bench/                   # untouched
├── SingleText.py or main.py # thin entry point
└── gui/
    ├── __init__.py
    ├── app.py               # SingleTextApp orchestrator only
    ├── config.py            # Colors, fonts, EXPLORER_IGNORED_DIRS, defaults
    ├── utils.py             # fallback_diff, derive_delta, percentile, build_bench_*
    ├── document_sync.py     # SourceEditor + _apply_edit + backend switching
    ├── benchmark_runner.py  # _run_bench_both, _show_bench_output, StressGuiRunner bridge
    ├── components/
    │   ├── topbar.py        # Backend switcher, panel buttons, SET FOLDER / FILES / RESET
    │   ├── statusbar.py     # Status Frame + StringVars
    │   └── bench_bar.py     # Workload/Size/Batch/Scale controls
    ├── views/
    │   ├── workspace.py     # PanelLayout (PanedWindow, sash fractions, visibility)
    │   ├── explorer_view.py # ExplorerEngine integration, Treeview, lazy population
    │   ├── source_editor.py # Source text widget + sync pipeline
    │   ├── message_panel.py # Message cards, reorder, delete, collapse
    │   └── block_panel.py   # Block cards + link/sync buttons (pure block chrome)
    ├── widgets/
    │   ├── card_base.py     # BaseCardView (collapse/destroy helpers)
    │   └── media/
    │       ├── image_card.py   # Image fetch, preview, cache, key bindings
    │       └── audio_card.py   # AudioPlayback lifecycle, tick/seek/volume
    └── collapse.py          # CardCollapseState (shared policy, if shared)
	
## Approach
1. **No MRO mixins.** `SingleTextApp` holds component instances: `self.topbar`, `self.statusbar`, `self.workspace`, `self.source_editor`, `self.message_panel`, `self.block_panel`, `self.image_cards`, `self.audio_cards`, `self.explorer_view`, `self.document_sync`, `self.collapse`, `self.benchmark`, `self.status_ctrl`.
2. **Thin `ComponentRegistry` only as a compatibility bridge.** It resolves legacy method names (`_panel_press`, `_render_messages`, etc.) to the owner component. Not used for regular app logic.
3. **Typed state dataclasses** in `gui/state.py` (`EditState`, `PanelState`, `MediaState`).
4. **Slim `runtime.py`** — explicit `__all__`, no wildcard re-exports.
5. **Callbacks, not reach-back.** Components call `self.app.do_X()` for actions that touch other components. They do not mutate sibling state directly.

---

## Task order and method moves

### Phase 1 — Foundation (zero behavior change)

**1.1 Create `gui/config.py`** (pure constants)
- `EXPLORER_IGNORED_DIRS`, `LOADING_TAG`, `LINKED_ROOT`
- `PANEL_LONG_PRESS_MS = 200`
- `im_start(role)`, `SAMPLE`
- Import `START`, `END` from `src.chatml_parser`

**1.2 Create `gui/utils.py`** (pure helpers)
- `fallback_diff`, `derive_delta`, `percentile`
- `build_bench_message`, `build_bench_document`
- `block_fence_label`, `block_card_label`

**1.3 Create `gui/state.py`** (typed state containers)
```python
@dataclass
class EditState:
    before: Dict[Any, Dict[str, Any]] = field(default_factory=dict)
    known: Dict[Any, str] = field(default_factory=dict)
    patches: int = 0
    projection_after: Optional[str] = None
    status_after: Optional[str] = None
    save_after: Optional[str] = None
    updating: bool = False

@dataclass
class PanelState:
    visible: Set[str] = field(default_factory=lambda: {"explorer","source","messages","blocks"})
    buttons: Dict[str, Any] = field(default_factory=dict)
    panes: Dict[str, Any] = field(default_factory=dict)
    block_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    message_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    image_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    audio_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    audio_players: Dict[str, Any] = field(default_factory=dict)
    long_press_after: Optional[str] = None
    pressed_panel: Optional[str] = None
    pane_order: List[str] = field(default_factory=lambda: ["explorer","source","messages","blocks"])
    sash_fractions: Dict[str, float] = field(default_factory=lambda: {"explorer":.16,"source":.32,"messages":.27})

@dataclass
class MediaState:
    image_modes: Dict[str, str] = field(default_factory=dict)
    remote_fetches: Set[str] = field(default_factory=set)
    remote_errors: Dict[str, str] = field(default_factory=dict)
    completed_audio: Set[str] = field(default_factory=set)
    previous_audio_ids: List[str] = field(default_factory=list)
    previous_image_ids: List[str] = field(default_factory=list)
    previous_block_ids: List[str] = field(default_factory=list)
    previous_message_ids: List[str] = field(default_factory=list)
    originals: Any = None
```

**1.4 Create `gui/runtime.py`** (slim shared exports)
```python
import tkinter as tk
from tkinter import ttk
from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.chatml_parser import START, END
from .config import SAMPLE

BACKENDS = {"piece": PieceBackend, "slot": SlotBackend}
__all__ = ["tk", "ttk", "START", "END", "SAMPLE", "BACKENDS"]
```

---

### Phase 2 — Thin launcher + app composition root

**2.1 Create `main.py`** at repo root
```python
from gui.app import SingleTextApp
import tkinter as tk
def main(): ...
```

**2.2 Create `gui/component.py`** (composition helper)
- `AppComponent`: wraps one implementation class, binds its unbound methods to `app`.
- `ComponentRegistry`: registers components, detects method-name collisions, stores `method_name -> component` map.
- `SingleTextApp.__getattr__` delegates to registry.

Key difference from AG1: Only **legacy names** go through registry. All new code calls `self.topbar._panel_press(...)` directly.

**2.3 Rewrite `gui/app.py`** as composition root
- Import only what it needs directly: `tk`, `Path`, state dataclasses, component classes.
- `__init__` instantiates state, creates components in dependency order, calls `build()` on each.
- Expose backward-compat aliases via `ComponentRegistry` for smoke-test-facing names.

---

### Phase 3 — Extract independent components first

Extract in this exact order because each depends only on `self.app` and basic Tk:

**3.1 `gui/components/statusbar.py`** — `StatusBar`
- Methods: `_build_statusbar`
- Creates: `doc_var`, `block_var`, `message_var`, `patch_var`, `cursor_var`, `save_var`, `statusbar`

**3.2 `gui/components/bench_bar.py`** — `BenchBar`
- Methods: `_build_bench_bar`
- Creates: `bench_case_var`, `bench_size_var`, `bench_batch_var`, `stress_scale_var`, `bench_status_var`

**3.3 `gui/collapse.py`** — `CollapsePolicy`
- Methods: `_card_collapsed`, `_toggle_card_collapse`, `_on_collapse_all_toggled`
- Pure state manipulation; no widget creation

---

### Phase 4 — Extract view panels

**4.1 `gui/views/source_editor.py`** — `SourceEditor`
- Methods: `_build_source_editor`, `_on_source_modified`, `_on_source_key`
- Creates: `source_text`, `source_info_var`

**4.2 `gui/views/workspace.py`** — `WorkspacePanel`
- Methods: `_build_workspace`, `_visible_pane_keys`, `_on_sash_release`, `_place_panes_sash`, `_schedule_canvas_update`, `_update_canvas_scrollregion`, `_apply_panel_layout`, `_toggle_bench_panel`
- Creates: `workspace`, `panes`, `messages_canvas/inner`, `blocks_canvas/inner`

**4.3 `gui/views/explorer_view.py`** — `ExplorerView`
- Methods: `_build_explorer_pane`, `_explorer_reload`, `_explorer_populate`, `_explorer_insert_batch`, `_explorer_on_expand`, `_explorer_render_linked_section`, `_explorer_apply_row_mode`, `_explorer_refresh_modes`, `_explorer_on_click`, `_explorer_on_space`, `_explorer_on_double_click`, `_explorer_target_id`, `_explorer_insertion_hint`, `_explorer_cycle_path`, `_explorer_cycle_folder`, `_explorer_clear_message`, `_sync_current_tree`, `_explorer_after_ops`
- Creates: `explorer_tree`, `explorer_info_var`

**4.4 `gui/components/topbar.py`** — `Topbar`
- Methods: `_build_topbar`, `_bind_keys`, `_remember_clipboard_after_copy`, `_on_close`, `_panel_press`, `_panel_release`, `_panel_leave`, `_panel_long_press_fire`, `_toggle_panel`
- **Keep `_on_close` here** — it calls `self.audio_players` and clipboard. Later Task 4 will delegate audio cleanup to `AudioCards`.

---

### Phase 5 — Extract card panels and media

**5.1 `gui/views/message_panel.py`** — `MessagePanel`
- Methods: `_sync_message_cards`, `_render_messages`, `_cycle_message_role`, `_message_span`, `_move_message`, `_delete_message`, `_set_active_message`, `_active_message`, `_apply_active_message_highlight`

**5.2 `gui/views/block_panel.py`** — `BlockPanel`
- Methods: `_sync_block_card_order`, `_render_blocks`, `_block_header_label`, `_suggest_link_path`, `_backend_block_containing_range`, `_backend_block_id_for_card`, `_on_projection_selected`, `_refresh_after_projection`, `_render_image_preview`, `_link_block_dialog`, `_sync_block_file`, `_set_project_root`, `_open_project_root`, `_unique_default_path`, `_save_all_blocks`

**5.3 `gui/widgets/media/image_card.py`** — `ImageCards`
- Methods: `_image_by_id`, `_inline_image_source`, `_inline_image_mode`, `_source_digest`, `_inline_original_entry`, `_preview_photo`, `_queue_remote_image_fetch`, `_render_inline_image_card`, `_update_inline_image_card`, `_on_inline_image_key`, `_on_inline_image_modified`, `_apply_inline_image_mode`

**5.4 `gui/widgets/media/audio_card.py`** — `AudioCards`
- Methods: `_audio_by_id`, `_audio_local_path`, `_audio_time`, `_render_inline_audio_card`, `_audio_sync_play_button`, `_audio_ensure_player`, `_audio_play_pause`, `_audio_seek`, `_audio_set_position`, `_audio_volume`, `_audio_tick`

**5.5 `gui/widgets/card_base.py`** — `BaseCardView` (shared helpers)
- `set_collapsed(widget, collapsed)`, `safe_destroy(widget)`

---

### Phase 6 — Extract domain controllers

**6.1 `gui/document_sync.py`** — `DocumentSync`
- Methods: `_switch_backend`, `_state_dir`, `_inline_image_cache_path`, `_new_projection_manager`, `_refresh_tree_from_backend`, `_on_source_key`, `_on_source_modified`, `_process_block_input`, `_process_message_input`, `_invalidate_inline_image_state_for_edit`, `_apply_edit`, `_set_text_without_scroll`, `_sync_label_var`, `_sync_blocks`, `_schedule_projections`, `_flush_projections`, `_on_block_key`, `_on_block_modified`, `_on_message_key`, `_on_message_modified`

Note: `_flush_projections` stays in `DocumentSync` for now. It is the app's refresh orchestrator. It calls sibling components, which is acceptable because `SingleTextApp` passes itself as `app`. The alternative (extracting `SyncOrchestrator`) adds indirection without reducing coupling because `_flush_projections` is already the single owner of the refresh sequence.

**6.2 `gui/benchmark_runner.py`** — `BenchmarkRunner`
- Methods: `_run_bench_both`, `_show_bench_output`, `_run_stress_visual`

**6.3 `gui/status.py`** — `StatusController`
- Methods: `_schedule_status`, `_flush_status`, `_schedule_save`, `_save_now`, `_reset_document`

---

### Phase 7 — Backward compatibility bridge

The original `gui.py` exposed module-level names AND `SingleTextApp` with 90+ methods.

**7.1 `gui/__init__.py`**
```python
from .app import SingleTextApp
from .config import SAMPLE, im_start, EXPLORER_IGNORED_DIRS
from .runtime import END, ExplorerEngine, MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE
from .utils import fallback_diff, derive_delta, percentile, build_bench_message, build_bench_document

__all__ = ["SingleTextApp", "SAMPLE", "im_start", "END", ...]
```

**7.2 `gui.py` (repo root)** — thin compat launcher
```python
from main import main
if __name__ == "__main__":
    main()
```

**7.3 `SingleTextApp.__getattr__`** resolves legacy names:
- Build `ComponentRegistry._by_method` map at `_compose_components()` time.
- Smoke tests calling `app._panel_double_click`, `app._panel_click`, `app._panel_click_after`, `app._panel_click_fire` resolve to `Topbar`.
- All existing method names from the monolith resolve to their owner component.

---

## Critical rules during extraction

1. **One component per file.** No file contains more than one class.
2. **No `from ...runtime import *`.** Every module imports exactly what it uses.
3. **No new circular imports.** Dependency direction is: `components/views/widgets → app → src/`.
4. **Smoke tests must stay green after each component extraction.** Run `python tools/cards_smoke.py` after every 2-3 files.
5. **Keep exact method names on the compatibility registry.** If a smoke test calls `app._panel_click`, `Topbar` must have `_panel_click` as an alias.

---

## Validation

```powershell
python tools/cards_smoke.py
python tools/explorer_smoke.py
python tools/paste_smoke.py
python -m pytest tests/
```

Run after each phase, not just at the end.

---

## Out of scope

- GUI visual changes.
- Backend logic changes.
- Adding new features.
- Fixing the existing bugs in the original monolith (e.g., `_toggle_bench_panel` just calls `_run_bench_both`).
