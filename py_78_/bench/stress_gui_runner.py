"""
Visual Stress Test runner for the Tkinter GUI.

v60 version:
  * runs MessageStore, PieceTable, and SyncPump backends;
  * wraps the generated markdown stress document in ChatML so message cards exist;
  * drives block edits through the real GUI block textareas when visible;
  * forces a visual refresh after each edit so source/messages/blocks visibly move.
"""

from __future__ import annotations

import time
from typing import Any

from bench.stress_content import StressContent, build_stress_content, build_expected_block_bodies
from bench.stress_scenario import build_full_scenario, StressScenario, RefModel
from src.chatml_parser import END, START, parse as chatml_parse


def _block_body_end(block) -> int:
    if isinstance(block, dict):
        return int(block.get("bodyEnd", block.get("body_end", 0)))
    return int(getattr(block, "body_end", 0))


def _block_body_start(block) -> int:
    if isinstance(block, dict):
        return int(block.get("bodyStart", block.get("body_start", 0)))
    return int(getattr(block, "body_start", 0))


def _block_id(block) -> str:
    if isinstance(block, dict):
        return str(block.get("id", ""))
    return str(getattr(block, "id", ""))


def _wrap_chatml(content: StressContent) -> StressContent:
    """GUI stress uses ChatML so the message panel is meaningful."""
    phase1 = f"{START}assistant\n{content.phase1}{END}\n"
    expected = f"{START}assistant\n{content.expected}{END}\n"
    return StressContent(
        phase1=phase1,
        block_edits=list(content.block_edits),
        deletes=list(content.deletes),
        expected=expected,
    )


class StressGuiRunner:
    """Manages the 3-phase visual stress test inside SingleTextApp."""

    def __init__(self, app, scale: int, make_backend):
        self.app = app
        self.scale = scale
        self.make_backend = make_backend
        self.content = _wrap_chatml(build_stress_content(scale))
        self.kind_idx = 0
        self.kinds = [kind for kind in ("message", "piece", "slot")]
        self.results: list[dict] = []
        self.lines: list[str] = []

        self.block_idx = 0
        self.phase2_frames: list[float] = []
        self.phase2_edits = 0
        self.phase2_t0 = 0.0
        self.phase3_frames: list[float] = []
        self.phase3_deletes = 0
        self.phase3_t0 = 0.0
        self.phase1_result: dict[str, Any] = {}
        self.overall_t0 = 0.0

    # ── GUI helpers ────────────────────────────────────────────────────

    def _ensure_visual_panels(self) -> None:
        a = self.app
        wanted = {"source", "messages", "blocks"}
        if not wanted.issubset(a.visible_panels):
            a.visible_panels.update(wanted)
            try:
                a._apply_panel_layout()
            except Exception:
                pass

    def _sync_tree(self) -> None:
        a = self.app
        if hasattr(a.backend, "tree"):
            try:
                a.tree = a.backend.tree()
                return
            except Exception:
                pass
        a.tree = chatml_parse(a.backend.text(), getattr(a, "tree", None))

    def _tree_blocks(self) -> list[dict[str, Any]]:
        self._sync_tree()
        return list(self.app.tree.get("blocks", []))

    def _force_visual_sync(self) -> None:
        a = self.app
        try:
            if getattr(a, "proj_after", None):
                try:
                    a.root.after_cancel(a.proj_after)
                except Exception:
                    pass
                a.proj_after = None
            text = a.backend.text()
            a._set_text_without_scroll(a.source_text, text)
            self._sync_tree()
            a._sync_message_cards(text)
            a._sync_block_cards(text, force=False)
            a._schedule_status()
            a.root.update()
        except Exception:
            try:
                a.root.update_idletasks()
            except Exception:
                pass

    def _set_backend_buttons(self, kind: str) -> None:
        a = self.app
        try:
            a._sync_label_var()
        except Exception:
            try:
                a.backend_name_var.set(a.backend.name)
            except Exception:
                pass
        for btn in getattr(a, "_backend_buttons", []):
            try:
                btn.configure(
                    bg="#171713" if getattr(btn, "_kind", None) == kind else "#ece9de",
                    fg="white" if getattr(btn, "_kind", None) == kind else "#171713",
                )
            except Exception:
                pass

    # ── runner lifecycle ───────────────────────────────────────────────

    def start(self):
        self._ensure_visual_panels()
        self._run_next_backend()

    def _run_next_backend(self):
        if self.kind_idx >= len(self.kinds):
            self._finish()
            return

        kind = self.kinds[self.kind_idx]
        a = self.app
        try:
            a.backend_kind.set(kind)
        except Exception:
            pass
        a.backend = self.make_backend(kind)
        try:
            a.projections = a._new_projection_manager()
            a.explorer.backend = a.backend
            a.explorer.registry = a.projections.files
        except Exception:
            pass
        self._set_backend_buttons(kind)

        try:
            a.bench_status_var.set(f"stress: {kind} Phase 1")
            a.root.update_idletasks()
        except Exception:
            pass

        self.overall_t0 = time.perf_counter()
        t0 = time.perf_counter()
        self._phase1_load(kind)
        ph1_wall = (time.perf_counter() - t0) * 1000
        self.phase1_result = {"wall": ph1_wall, "charsDelivered": len(self.content.phase1), "frames": []}

        self.block_idx = 0
        self.phase2_frames = []
        self.phase2_edits = 0
        self.phase2_t0 = time.perf_counter()
        try:
            a.bench_status_var.set(f"stress: {kind} Phase 2")
            a.root.after(100, self._phase2_tick)
        except Exception:
            self._phase2_tick_sync()

    def _phase1_load(self, kind: str):
        a = self.app
        a.backend.reset(self.content.phase1)
        self._sync_tree()
        try:
            a._set_text_without_scroll(a.source_text, a.backend.text())
            a.known_values[a.source_text] = a.backend.text()
            a._render_messages()
            a._render_blocks()
            a._schedule_status()
            a.root.update()
        except Exception:
            pass

    # ── phase 2: append text to blocks ─────────────────────────────────

    def _phase2_tick(self):
        a = self.app
        content = self.content
        idx = self.block_idx
        blocks = self._tree_blocks()

        if idx >= min(len(content.block_edits), len(blocks)):
            self.phase2_wall = (time.perf_counter() - self.phase2_t0) * 1000
            self.block_idx = 0
            self.phase3_frames = []
            self.phase3_deletes = 0
            self.phase3_t0 = time.perf_counter()
            try:
                a.bench_status_var.set(f"stress: {self.kinds[self.kind_idx]} Phase 3")
                a.root.after(100, self._phase3_tick)
            except Exception:
                self._phase3_tick_sync()
            return

        block = blocks[idx]
        block_id = _block_id(block)
        edit_text = content.block_edits[idx]
        f_start = time.perf_counter()
        view = a.block_views.get(block_id) if hasattr(a, "block_views") else None

        if view and view.get("area"):
            area = view["area"]
            try:
                area.config(state="normal")
                area.focus_set()
                area.mark_set("insert", "end")
                area.insert("end", edit_text)
                a._process_block_input(area, block_id)
                if area.winfo_exists():
                    a.known_values[area] = area.get("1.0", "end-1c")
            except Exception:
                self._direct_append(block, edit_text)
        else:
            self._direct_append(block, edit_text)

        self._force_visual_sync()
        self.phase2_frames.append((time.perf_counter() - f_start) * 1000)
        self.phase2_edits += 1
        self.block_idx += 1
        try:
            a.bench_status_var.set(f"stress: Phase 2 block {idx + 1}/{min(len(content.block_edits), len(blocks))}")
            a.root.after(80, self._phase2_tick)
        except Exception:
            pass

    def _direct_append(self, block, edit_text: str) -> None:
        a = self.app
        try:
            if hasattr(a.backend, "edit_block_body"):
                rel = _block_body_end(block) - _block_body_start(block)
                a.backend.edit_block_body(_block_id(block), rel, rel, edit_text)
            else:
                a.backend.apply_edit({"start": _block_body_end(block), "end": _block_body_end(block), "inserted": edit_text})
        except Exception:
            pass

    def _phase2_tick_sync(self):
        content = self.content
        blocks = self._tree_blocks()
        for idx in range(min(len(content.block_edits), len(blocks))):
            self._direct_append(blocks[idx], content.block_edits[idx])
            self._force_visual_sync()
        self.phase2_wall = 0
        self._phase3_tick_sync()

    # ── phase 3: delete text from blocks ───────────────────────────────

    def _phase3_tick(self):
        a = self.app
        content = self.content
        idx = self.block_idx
        blocks = self._tree_blocks()

        if idx >= min(len(content.deletes), len(blocks)):
            self.phase3_wall = (time.perf_counter() - self.phase3_t0) * 1000
            self._verify()
            return

        del_ = content.deletes[idx]
        if del_ is None:
            self.block_idx += 1
            try:
                a.root.after(20, self._phase3_tick)
            except Exception:
                self._phase3_tick_sync()
            return

        block = blocks[idx]
        block_id = _block_id(block)
        rel_start, rel_end = del_
        f_start = time.perf_counter()
        view = a.block_views.get(block_id) if hasattr(a, "block_views") else None

        if view and view.get("area"):
            area = view["area"]
            try:
                area.config(state="normal")
                area.focus_set()
                area.tag_remove("sel", "1.0", "end")
                area.delete(f"1.0 + {rel_start} chars", f"1.0 + {rel_end} chars")
                a._process_block_input(area, block_id)
                if area.winfo_exists():
                    a.known_values[area] = area.get("1.0", "end-1c")
            except Exception:
                self._direct_delete(block, rel_start, rel_end)
        else:
            self._direct_delete(block, rel_start, rel_end)

        self._force_visual_sync()
        self.phase3_frames.append((time.perf_counter() - f_start) * 1000)
        self.phase3_deletes += 1
        self.block_idx += 1
        try:
            a.bench_status_var.set(f"stress: Phase 3 delete {idx + 1}/{min(len(content.deletes), len(blocks))}")
            a.root.after(80, self._phase3_tick)
        except Exception:
            pass

    def _direct_delete(self, block, rel_start: int, rel_end: int) -> None:
        a = self.app
        try:
            if hasattr(a.backend, "edit_block_body"):
                a.backend.edit_block_body(_block_id(block), rel_start, rel_end, "")
            else:
                abs_start = _block_body_start(block) + rel_start
                abs_end = _block_body_start(block) + rel_end
                a.backend.apply_edit({"start": abs_start, "end": abs_end, "inserted": ""})
        except Exception:
            pass

    def _phase3_tick_sync(self):
        content = self.content
        blocks = self._tree_blocks()
        for idx in range(min(len(content.deletes), len(blocks))):
            del_ = content.deletes[idx]
            if del_ is None:
                continue
            self._direct_delete(blocks[idx], del_[0], del_[1])
            self._force_visual_sync()
        self._verify()

    # ── verification / output ──────────────────────────────────────────

    def _verify(self):
        a = self.app
        self._sync_tree()
        actual_full = a.backend.text()
        expected_full = self.content.expected
        total_wall = (time.perf_counter() - self.overall_t0) * 1000 if self.overall_t0 else 0

        m = {
            "name": a.backend.name,
            "phase1": self.phase1_result,
            "phase2": {"wall": getattr(self, "phase2_wall", 0), "frames": self.phase2_frames, "edits": self.phase2_edits},
            "phase3": {"wall": getattr(self, "phase3_wall", 0), "frames": self.phase3_frames, "deletes": self.phase3_deletes},
            "totalWall": total_wall,
            "correctness": {"pass": False, "charsTotal": len(expected_full), "charsDiff": 0, "details": []},
        }

        max_cmp = min(len(actual_full), len(expected_full))
        diff_pos = -1
        for i in range(max_cmp):
            if actual_full[i] != expected_full[i]:
                diff_pos = i
                break
        if diff_pos == -1 and len(actual_full) == len(expected_full):
            m["correctness"]["details"].append("Full document text: ✓ PASS (exact match)")
        else:
            if diff_pos == -1:
                diff_pos = max_cmp
            actual_snip = actual_full[diff_pos:diff_pos + 80]
            expected_snip = expected_full[diff_pos:diff_pos + 80]
            m["correctness"]["details"].append(f"Full document text: ✗ FAIL at pos {diff_pos}")
            m["correctness"]["details"].append(f"  expected: {repr(expected_snip)}")
            m["correctness"]["details"].append(f"  actual:   {repr(actual_snip)}")
            m["correctness"]["charsDiff"] = abs(len(actual_full) - len(expected_full))

        actual_blocks = a.backend.scan()
        expected_bodies = build_expected_block_bodies(self.content)
        for i in range(max(len(expected_bodies), len(actual_blocks))):
            if i >= len(expected_bodies):
                m["correctness"]["details"].append(f"Block {i + 1}: EXTRA (unexpected block)")
                continue
            if i >= len(actual_blocks):
                m["correctness"]["details"].append(f"Block {i + 1}: MISSING (expected body)")
                continue
            exp = expected_bodies[i]
            act = actual_full[_block_body_start(actual_blocks[i]):_block_body_end(actual_blocks[i])]
            if act == exp:
                m["correctness"]["details"].append(f"Block {i + 1} body: ✓ PASS")
            else:
                b_diff = -1
                for j in range(min(len(act), len(exp))):
                    if act[j] != exp[j]:
                        b_diff = j
                        break
                if b_diff == -1 and len(act) != len(exp):
                    b_diff = min(len(act), len(exp))
                e_s = exp[max(0, (b_diff or 0) - 5):min(len(exp), (b_diff or 0) + 45)]
                a_s = act[max(0, (b_diff or 0) - 5):min(len(act), (b_diff or 0) + 45)]
                m["correctness"]["details"].append(
                    f"Block {i + 1} body: ✗ FAIL at {b_diff or 'len'} expected={repr(e_s)} got={repr(a_s)}"
                )

        if len(expected_bodies) == len(actual_blocks):
            m["correctness"]["details"].append(f"Block count: ✓ PASS ({len(expected_bodies)})")
        else:
            m["correctness"]["details"].append(f"Block count: ✗ FAIL expected {len(expected_bodies)} got {len(actual_blocks)}")

        m["correctness"]["pass"] = all("✓" in d for d in m["correctness"]["details"])
        self.results.append(m)
        self._append_result_lines(m)

        self.kind_idx += 1
        if self.kind_idx >= len(self.kinds):
            self._finish()
        else:
            try:
                a.root.after(250, self._run_next_backend)
            except Exception:
                self._run_next_backend()

    def _append_result_lines(self, m: dict) -> None:
        self.lines.append(f"\n[{m['name']}]\n")
        self.lines.append(f"  total wall    : {m['totalWall']:.1f} ms\n")
        self.lines.append("  ── Phase 1: Load ChatML message ──\n")
        self.lines.append(f"    wall        : {m['phase1']['wall']:.1f} ms\n")
        self.lines.append(f"    chars       : {m['phase1'].get('charsDelivered', 0)}\n")
        self.lines.append("  ── Phase 2: Type into block editors ──\n")
        self.lines.append(f"    wall        : {m['phase2']['wall']:.1f} ms\n")
        self.lines.append(f"    edits       : {m['phase2']['edits']}\n")
        if m['phase2']['frames']:
            self.lines.append(f"    p95 frame   : {self._percentile(m['phase2']['frames'], 0.95):.2f} ms\n")
        self.lines.append("  ── Phase 3: Delete from block editors ──\n")
        self.lines.append(f"    wall        : {m['phase3']['wall']:.1f} ms\n")
        self.lines.append(f"    deletes     : {m['phase3']['deletes']}\n")
        if m['phase3']['frames']:
            self.lines.append(f"    p95 frame   : {self._percentile(m['phase3']['frames'], 0.95):.2f} ms\n")
        self.lines.append("  ── Correctness ──\n")
        self.lines.append(f"    status      : {'✓ ALL PASS' if m['correctness']['pass'] else '✗ FAILURES'}\n")
        for d in m["correctness"]["details"]:
            self.lines.append(f"      {d}\n")

    @staticmethod
    def _percentile(values: list[float], q: float) -> float:
        if not values:
            return 0.0
        ordered = sorted(values)
        return ordered[min(len(ordered) - 1, int(len(ordered) * q))]

    def _finish(self):
        a = self.app
        if self.results:
            fastest = min(self.results, key=lambda r: r["totalWall"])
            slowest = max(self.results, key=lambda r: r["totalWall"])
            ratio = slowest["totalWall"] / max(1e-6, fastest["totalWall"])
            self.lines.append(f"\n==> faster total wall : {fastest['name']}  ({ratio:.2f}x vs slowest)\n")
            for result in self.results:
                status = "all-pass" if result["correctness"]["pass"] else "FAIL"
                self.lines.append(f"==> {result['name']} correctness: {status}\n")
        self.lines.append("\nDocument left in final state. Click Reset to restore.\n")
        try:
            a.bench_status_var.set("stress done")
            a._show_bench_output("".join(self.lines))
        except Exception:
            print("".join(self.lines))
