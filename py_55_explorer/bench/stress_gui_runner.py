"""
Visual Stress Test runner for the Tkinter GUI – updated for ChatML 3-panel.

Drives the 3-phase stress test through the real GUI pipeline:
  Phase 1 – Load document via backend.reset(), user sees blocks+messages appear
  Phase 2 – Type into block editors, user sees text appear in blocks, messages, source
  Phase 3 – Delete from block editors, user sees deletions everywhere
  Verify  – Full correctness check, results in popup

Works with new 3-panel GUI (TEXT/MESSAGES/BLOCKS toggles) and ChatML parser.
"""

from __future__ import annotations
import time
from typing import Any

from bench.stress_content import build_stress_content, build_expected_block_bodies
from src.chatml_parser import parse as chatml_parse


def _block_body_end(block) -> int:
    if isinstance(block, dict):
        return block.get("bodyEnd", block.get("body_end", 0))
    return getattr(block, "body_end", 0)


def _block_body_start(block) -> int:
    if isinstance(block, dict):
        return block.get("bodyStart", block.get("body_start", 0))
    return getattr(block, "body_start", 0)


def _block_id(block) -> str:
    if isinstance(block, dict):
        return block.get("id", "")
    return getattr(block, "id", "")


class StressGuiRunner:
    """Manages the 3-phase visual stress test inside SingleTextApp."""

    def __init__(self, app, scale: int, make_backend):
        self.app = app
        self.scale = scale
        self.make_backend = make_backend
        self.content = build_stress_content(scale)
        self.kind_idx = 0
        self.kinds = ["piece", "slot"]
        self.results: list[dict] = []
        self.lines: list[str] = []

        self.block_idx = 0
        self.phase2_frames: list[float] = []
        self.phase2_edits = 0
        self.phase2_t0 = 0.0
        self.phase3_frames: list[float] = []
        self.phase3_deletes = 0
        self.phase3_t0 = 0.0
        self.phase1_result = {}

    def start(self):
        self._run_next_backend()

    def _run_next_backend(self):
        if self.kind_idx >= len(self.kinds):
            self._finish()
            return

        kind = self.kinds[self.kind_idx]
        a = self.app
        # Switch backend
        try:
            a.backend_kind.set(kind)
        except Exception:
            pass
        a.backend = self.make_backend(kind)
        # Update UI label if method exists, else set var directly
        try:
            a._sync_label_var()
        except AttributeError:
            try:
                a.backend_name_var.set(a.backend.name)
            except Exception:
                pass

        try:
            a.bench_status_var.set(f"stress: {kind} Phase 1")
        except Exception:
            pass
        try:
            a.root.update_idletasks()
        except Exception:
            pass

        t0 = time.perf_counter()
        self._phase1_load(kind)
        ph1_wall = (time.perf_counter() - t0) * 1000
        self.phase1_result = {"wall": ph1_wall, "chars": len(self.content.phase1)}

        self.block_idx = 0
        self.phase2_frames = []
        self.phase2_edits = 0
        self.phase2_t0 = time.perf_counter()
        try:
            a.bench_status_var.set(f"stress: {kind} Phase 2")
            a.root.after(100, self._phase2_tick)
        except Exception:
            # headless fallback – run synchronously
            self._phase2_tick_sync()

    def _phase1_load(self, kind: str):
        a = self.app
        # Reset backend with phase1 text
        a.backend.reset(self.content.phase1)
        # Update source text
        try:
            a._set_text_without_scroll(a.source_text, a.backend.text())
            a.known_values[a.source_text] = a.backend.text()
        except Exception:
            pass
        # Parse ChatML and render all panels
        try:
            a.tree = chatml_parse(a.backend.text())
            a._render_messages()
            a._render_blocks()
            a._schedule_status()
            # Compatibility: also populate a.blocks for old runner
            try:
                a._sync_blocks()
            except Exception:
                pass
            a.root.update_idletasks()
        except Exception:
            pass

    def _phase2_tick(self):
        a = self.app
        content = self.content
        idx = self.block_idx

        # Determine current blocks from backend
        blocks = a.backend.scan()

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

        if idx >= len(blocks):
            self.block_idx += 1
            try:
                a.root.after(10, self._phase2_tick)
            except Exception:
                self._phase2_tick_sync()
            return

        f_start = time.perf_counter()
        block = blocks[idx]
        block_id = _block_id(block)
        view = a.block_views.get(block_id) if hasattr(a, 'block_views') else None

        edit_text = content.block_edits[idx] if idx < len(content.block_edits) else ""

        # Try GUI path: insert into block textarea
        if view and view.get("area"):
            area = view["area"]
            try:
                area.config(state="normal")
                area.focus_set()
                area.mark_set("insert", "end")
                area.insert("end", edit_text)
                # Process as user input
                if hasattr(a, '_process_block_input'):
                    a._process_block_input(area, block_id)
                else:
                    # fallback direct backend edit
                    a.backend.apply_edit({"start": _block_body_end(block), "end": _block_body_end(block), "inserted": edit_text})
                    a.tree = chatml_parse(a.backend.text(), a.tree)
                    a._render_blocks()
                    a._render_messages()
                if area.winfo_exists():
                    a.known_values[area] = area.get("1.0","end-1c")
                a.root.update_idletasks()
            except Exception as e:
                # fallback to direct backend edit
                try:
                    a.backend.apply_edit({"start": _block_body_end(block), "end": _block_body_end(block), "inserted": edit_text})
                    a.tree = chatml_parse(a.backend.text(), a.tree)
                except Exception:
                    pass
        else:
            # No GUI view – direct backend edit
            try:
                a.backend.apply_edit({"start": _block_body_end(block), "end": _block_body_end(block), "inserted": edit_text})
                a.tree = chatml_parse(a.backend.text(), a.tree)
            except Exception:
                pass

        self.phase2_frames.append((time.perf_counter() - f_start)*1000)
        self.phase2_edits += 1
        self.block_idx += 1
        try:
            a.bench_status_var.set(f"stress: Phase 2 block {idx+1}/{min(len(content.block_edits), len(blocks))}")
            a.root.after(50, self._phase2_tick)
        except Exception:
            pass

    def _phase2_tick_sync(self):
        # Synchronous version for headless testing
        a = self.app
        content = self.content
        blocks = a.backend.scan()
        for idx in range(min(len(content.block_edits), len(blocks))):
            block = blocks[idx]
            edit_text = content.block_edits[idx]
            try:
                a.backend.apply_edit({"start": _block_body_end(block), "end": _block_body_end(block), "inserted": edit_text})
            except Exception:
                pass
        self.phase2_wall = 0
        self._phase3_tick_sync()

    def _phase3_tick(self):
        a = self.app
        content = self.content
        idx = self.block_idx

        blocks = a.backend.scan()

        if idx >= min(len(content.deletes), len(blocks)):
            self.phase3_wall = (time.perf_counter() - self.phase3_t0)*1000
            self._verify()
            return

        del_ = content.deletes[idx] if idx < len(content.deletes) else None
        if del_ is None:
            self.block_idx += 1
            try:
                a.root.after(10, self._phase3_tick)
            except Exception:
                self._phase3_tick_sync()
            return

        if idx >= len(blocks):
            self.block_idx += 1
            try:
                a.root.after(10, self._phase3_tick)
            except Exception:
                self._phase3_tick_sync()
            return

        f_start = time.perf_counter()
        block = blocks[idx]
        block_id = _block_id(block)
        view = a.block_views.get(block_id) if hasattr(a,'block_views') else None

        rel_start, rel_end = del_
        if view and view.get("area"):
            area = view["area"]
            try:
                area.config(state="normal")
                area.focus_set()
                area.tag_remove("sel","1.0","end")
                area.mark_set("insert", f"1.0 + {rel_start} chars")
                area.tag_add("sel", f"1.0 + {rel_start} chars", f"1.0 + {rel_end} chars")
                area.delete(f"1.0 + {rel_start} chars", f"1.0 + {rel_end} chars")
                if hasattr(a, '_process_block_input'):
                    a._process_block_input(area, block_id)
                if area.winfo_exists():
                    a.known_values[area] = area.get("1.0","end-1c")
                a.root.update_idletasks()
            except Exception:
                try:
                    abs_start = _block_body_start(block) + rel_start
                    abs_end = _block_body_start(block) + rel_end
                    a.backend.apply_edit({"start":abs_start,"end":abs_end,"inserted":""})
                    a.tree = chatml_parse(a.backend.text(), a.tree)
                except Exception:
                    pass
        else:
            try:
                abs_start = _block_body_start(block) + rel_start
                abs_end = _block_body_start(block) + rel_end
                a.backend.apply_edit({"start":abs_start,"end":abs_end,"inserted":""})
                a.tree = chatml_parse(a.backend.text(), a.tree)
            except Exception:
                pass

        self.phase3_frames.append((time.perf_counter()-f_start)*1000)
        self.phase3_deletes += 1
        self.block_idx += 1
        try:
            a.bench_status_var.set(f"stress: Phase 3 delete {idx+1}/{min(len(content.deletes), len(blocks))}")
            a.root.after(50, self._phase3_tick)
        except Exception:
            pass

    def _phase3_tick_sync(self):
        a = self.app
        content = self.content
        blocks = a.backend.scan()
        # direct backend deletes
        for idx in range(len(content.deletes)):
            if idx >= len(blocks):
                break
            del_ = content.deletes[idx]
            if del_ is None:
                continue
            block = blocks[idx]
            abs_start = _block_body_start(block) + del_[0]
            abs_end = _block_body_start(block) + del_[1]
            try:
                a.backend.apply_edit({"start":abs_start,"end":abs_end,"inserted":""})
            except Exception:
                pass
        self._verify()

    def _verify(self):
        a = self.app
        actual_full = a.backend.text()
        expected_full = self.content.expected

        total_wall = (time.perf_counter() - self.phase2_t0) if self.phase2_t0 else 0

        m = {
            "name": a.backend.name,
            "phase1": self.phase1_result,
            "phase2": {"wall": getattr(self, "phase2_wall",0), "frames": self.phase2_frames, "edits": self.phase2_edits},
            "phase3": {"wall": getattr(self, "phase3_wall",0), "frames": self.phase3_frames, "deletes": self.phase3_deletes},
            "totalWall": total_wall,
            "correctness": {"pass": False, "charsTotal": len(expected_full), "charsDiff":0, "details":[]},
        }

        # Full text diff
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
            actual_snip = actual_full[diff_pos:diff_pos+60]
            expected_snip = expected_full[diff_pos:diff_pos+60]
            m["correctness"]["details"].append(f"Full document text: ✗ FAIL at pos {diff_pos}")
            m["correctness"]["details"].append(f"  expected: {repr(expected_snip)}")
            m["correctness"]["details"].append(f"  actual:   {repr(actual_snip)}")
            m["correctness"]["charsDiff"] = abs(len(actual_full)-len(expected_full))

        # Block bodies
        actual_blocks = a.backend.scan()
        expected_bodies = build_expected_block_bodies(self.content)

        for i in range(max(len(expected_bodies), len(actual_blocks))):
            if i >= len(expected_bodies):
                m["correctness"]["details"].append(f"Block {i+1}: EXTRA (unexpected block)")
                continue
            if i >= len(actual_blocks):
                m["correctness"]["details"].append(f"Block {i+1}: MISSING (expected body)")
                continue
            exp = expected_bodies[i]
            act = actual_full[_block_body_start(actual_blocks[i]):_block_body_end(actual_blocks[i])]
            if act == exp:
                m["correctness"]["details"].append(f"Block {i+1} body: ✓ PASS")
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
                    f"Block {i+1} body: ✗ FAIL at {b_diff or 'len'} "
                    f"expected={repr(e_s)} got={repr(a_s)}"
                )

        if len(expected_bodies) == len(actual_blocks):
            m["correctness"]["details"].append(f"Block count: ✓ PASS ({len(expected_bodies)})")
        else:
            m["correctness"]["details"].append(
                f"Block count: ✗ FAIL expected {len(expected_bodies)} got {len(actual_blocks)}"
            )

        m["correctness"]["pass"] = all("✓" in d for d in m["correctness"]["details"])
        self.results.append(m)

        self.lines.append(f"\n[{m['name']}]\n")
        self.lines.append(f"  total wall    : {m['totalWall']:.1f} ms\n")
        self.lines.append("  ── Phase 1: Load ──\n")
        self.lines.append(f"    wall        : {m['phase1']['wall']:.1f} ms\n")
        self.lines.append("  ── Phase 2: Type into blocks ──\n")
        self.lines.append(f"    wall        : {m['phase2']['wall']:.1f} ms\n")
        self.lines.append(f"    edits       : {m['phase2']['edits']}\n")
        self.lines.append("  ── Phase 3: Delete ──\n")
        self.lines.append(f"    wall        : {m['phase3']['wall']:.1f} ms\n")
        self.lines.append(f"    deletes     : {m['phase3']['deletes']}\n")
        self.lines.append("  ── Correctness ──\n")
        self.lines.append(f"    status      : {'✓ ALL PASS' if m['correctness']['pass'] else '✗ FAILURES'}\n")
        for d in m["correctness"]["details"]:
            self.lines.append(f"      {d}\n")

        self.kind_idx += 1
        if self.kind_idx >= len(self.kinds):
            self._finish()
        else:
            try:
                a.root.after(200, self._run_next_backend)
            except Exception:
                self._run_next_backend()

    def _finish(self):
        a = self.app
        if len(self.results) == 2:
            r0, r1 = self.results[0], self.results[1]
            faster = r0["name"] if r0["totalWall"] < r1["totalWall"] else r1["name"]
            ratio = max(r0["totalWall"], r1["totalWall"]) / max(1e-6, min(r0["totalWall"], r1["totalWall"]))
            c0 = "all-pass" if r0["correctness"]["pass"] else "FAIL"
            c1 = "all-pass" if r1["correctness"]["pass"] else "FAIL"
            self.lines.append(f"\n==> faster total wall : {faster}  ({ratio:.2f}x)\n")
            self.lines.append(f"==> PieceTable correctness: {c0}  |  SyncPump correctness: {c1}\n")
        self.lines.append("\nDocument left in final state. Click Reset to restore.\n")
        try:
            a.bench_status_var.set("stress done")
            a._show_bench_output("".join(self.lines))
        except Exception:
            print("".join(self.lines))
