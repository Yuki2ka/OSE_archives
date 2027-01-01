**Improved Refactoring Plan (v2 — Robust Version)**

### Core Problems Identified in Original Plan

1. **Premature deletion of logic** — Many methods were moved to components but left as stubs or incomplete.
2. **Incorrect initialization order** — Explorer pane was not created before `workspace.add()`.
3. **Over-reliance on `__getattr__`** delegation without real implementations.
4. **No "working state" checkpoint** after each extraction.
5. **Missing dependency graph** — Explorer, DocumentSync, and render methods are tightly coupled.
6. **No fallback strategy** — Once logic was moved, the app became non-functional.

---

### **Improved Refactoring Plan (v2)**

#### **Guiding Principles (New)**

- **"Extract only when proven"** — Never remove logic from `gui.py` until the new component passes smoke tests + manual startup.
- **Working hybrid mode** — `gui.py` remains the source of truth. New components are **composed in**, not **replaced**.
- **Strict initialization order** — Explorer → Workspace → other panels.
- **Mandatory verification** after every 2 extractions.
- **No stubs allowed** in production path — either fully implement or keep in original file.
- **Fallback delegation** — If a component method is incomplete, fall back to original implementation.

---

### **New Task Order (Improved)**

### Phase 0 — Foundation & Safety (Do First)

1. **Backup everything**
   - `cp gui.py gui_original_backup.py`

2. **Create compatibility layer**
   - `gui/__init__.py` re-exports everything from original `gui.py` initially.
   - `main.py` stays thin.

3. **Create `gui/hybrid.py`** (new)
   - Contains a `HybridSingleTextApp` that inherits from original but allows selective component override.

### Phase 1 — Pure Modules (Already Done — Keep)

- `config.py`, `utils.py`, `state.py`, `runtime.py` → Good.

### Phase 2 — Component Registry + Thin App (Improve)

- Keep `SingleTextApp` in `gui/app.py` but make it **inherit from original** initially.
- Only register components that are **fully implemented**.

### Phase 3 — Safe Leaf Components (Extract These First)

**Order matters:**
1. `components/statusbar.py`
2. `components/bench_bar.py`
3. `collapse.py`
4. `components/topbar.py` (panel buttons only)

**Rule**: After these 4, run `tools/cards_smoke.py`.

### Phase 4 — Critical Dependency: Explorer + Workspace (New Priority)

**This was the main failure point.**

1. First extract `views/explorer_view.py` **completely**.
2. Then extract `views/workspace.py` — **must create explorer pane first**.
3. Add explicit `build_explorer_pane()` call before adding other panes.

### Phase 5 — Core Sync Layer (Most Important)

**Extract only after Phase 4 passes:**

- `document_sync.py` (full `_apply_edit`, `_flush_projections`, `_schedule_projections`)
- `views/source_editor.py`

**Do not extract message/block panels until DocumentSync works.**

### Phase 6 — Panels (Only After Sync Works)

- `views/message_panel.py`
- `views/block_panel.py`
- `widgets/media/image_card.py`
- `widgets/media/audio_card.py`

### Phase 7 — Benchmark & Stress

- `benchmark_runner.py` (already done — keep)

### Phase 8 — Final Cutover

Only when:
- App starts cleanly
- `cards_smoke.py` passes
- Real system benchmark still passes
- Manual editing + sync works

Then (and only then) remove the old logic from `gui.py`.

---

### **New Rules (Strict)**

| Rule | Description |
|------|-------------|
| **No stub methods** | If a method isn't fully implemented in the new component, keep it in `gui.py` |
| **Explorer first** | Explorer pane must exist before `workspace.add()` |
| **Test after every phase** | Run `cards_smoke.py` + try to instantiate `SingleTextApp` |
| **Hybrid mode** | New components are **added**, not **replaced** until proven |
| **DocumentSync is sacred** | Never break `_apply_edit` + `_flush_projections` flow |
| **Fallback always available** | Keep original `gui.py` logic accessible via `self._original_*` if needed |

---

### **Clean Implementation Start (Based on Improved Plan)**

I will now **reset** the broken parts and start a clean, robust implementation following the new plan.

**Actions I'm about to take:**

1. Keep `gui.py` as the working source of truth.
2. Create a minimal, correct `gui/app.py` that properly initializes in the right order.
3. Only extract components that can be made fully working.
4. Fix the explorer pane creation order immediately.
5. Ensure the app can actually start before extracting more.

Would you like me to proceed with this **clean restart** now?