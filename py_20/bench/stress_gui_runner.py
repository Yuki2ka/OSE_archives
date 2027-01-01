"""
Visual Stress Test runner for the Tkinter GUI.

Drives the 3-phase stress test through the real GUI pipeline:
  Phase 1 – Load document, user sees blocks appear
  Phase 2 – Type into block editors, user sees text appear
  Phase 3 – Delete from block editors, user sees deletions
  Verify  – Full correctness check, results in popup window
"""

from __future__ import annotations
import time
from typing import Any, Optional

from bench.stress_content import build_stress_content, build_expected_block_bodies


class StressGuiRunner:
    """Manages the 3-phase visual stress test inside a SingleTextApp GUI."""

    def __init__(self, app, scale: int, make_backend):
        self.app = app
        self.scale = scale
        self.make_backend = make_backend
        self.content = build_stress_content(scale)
        self.kind_idx = 0
        self.kinds = ["piece", "slot"]
        self.results: list[dict] = []
        self.lines: list[str] = []

        # Phase state
        self.block_idx = 0
        self.phase2_frames: list[float] = []
        self.phase2_edits = 0
        self.phase2_t0 = 0.0
        self.phase3_frames: list[float] = []
        self.phase3_deletes = 0
        self.phase3_t0 = 0.0

    def start(self):
        """Begin running on the first backend."""
        self._run_next_backend()

    def _run_next_backend(self):
        """Switch to the next backend and run all 3 phases."""
        if self.kind_idx >= len(self.kinds):
            self._finish()
            return

        kind = self.kinds[self.kind_idx]
        a = self.app
        a.backend_kind.set(kind)
        a.backend = self.make_backend(kind)
        a._sync_label_var()
        a.bench_status_var.set(f"stress: {kind} Phase 1")
        a.root.update_idletasks()

        # Phase 1: load the document
        t0 = time.perf_counter()
        self._stress_phase1(kind)
        ph1_wall = (time.perf_counter() - t0) * 1000

        self.phase1_result = {"wall": ph1_wall, "chars": len(self.content.phase1)}

        # Phase 2: schedule incremental block edits
        self.block_idx = 0
        self.phase2_frames = []
        self.phase2_edits = 0
        self.phase2_t0 = time.perf_counter()
        a.bench_status_var.set(f"stress: {kind} Phase 2")
        a.root.after(100, self._phase2_tick)

    def _stress_phase1(self, kind: str):
        """Phase 1: Load document via backend.reset(), then refresh GUI."""
        a = self.app
        a.backend.reset(self.content.phase1)
        a._set_text_without_scroll(a.source_text, a.backend.text())
        a.known_values[a.source_text] = a.backend.text()
        a._sync_blocks()
        a._render_blocks()
        a._schedule_status()
        a.root.update_idletasks()

    def _phase2_tick(self):
        """Phase 2: Append text to each block's textarea, one at a time."""
        a = self.app
        idx = self.block_idx
        content = self.content

        if idx >= min(len(content.block_edits), len(a.blocks)):
            self.phase2_wall = (time.perf_counter() - self.phase2_t0) * 1000
            # Move to Phase 3
            self.block_idx = 0
            self.phase3_frames = []
            self.phase3_deletes = 0
            self.phase3_t0 = time.perf_counter()
            a.bench_status_var.set(f"stress: {self.kinds[self.kind_idx]} Phase 3")
            a.root.after(100, self._phase3_tick)
            return

        # Re-scan for fresh positions (edits shift subsequent blocks)
        a._sync_blocks()
        if idx >= len(a.blocks):
            self.block_idx = idx + 1
            a.root.after(10, self._phase2_tick)
            return

        f_start = time.perf_counter()
        block_id = a.blocks[idx]["id"]
        view = a.block_views.get(block_id)
        if view and view.get("area"):
            area = view["area"]
            edit_text = content.block_edits[idx]
            area.config(state="normal")
            area.focus_set()
            area.mark_set("insert", "end")
            area.insert("end", edit_text)
            a._process_block_input(area, block_id)
            if area.winfo_exists():
                a.known_values[area] = area.get("1.0", "end-1c")
            a.root.update_idletasks()

        self.phase2_frames.append((time.perf_counter() - f_start) * 1000)
        self.phase2_edits += 1
        self.block_idx = idx + 1
        a.bench_status_var.set(
            f"stress: Phase 2 block {idx+1}/{min(len(content.block_edits), len(a.blocks))}"
        )
        a.root.after(50, self._phase2_tick)

    def _phase3_tick(self):
        """Phase 3: Delete text from blocks, one at a time."""
        a = self.app
        idx = self.block_idx
        content = self.content

        if idx >= min(len(content.deletes), len(a.blocks)):
            self.phase3_wall = (time.perf_counter() - self.phase3_t0) * 1000
            self._verify()
            return

        del_ = content.deletes[idx]
        if del_ is None:
            self.block_idx = idx + 1
            a.root.after(10, self._phase3_tick)
            return

        # Re-scan for fresh positions
        a._sync_blocks()
        if idx >= len(a.blocks):
            self.block_idx = idx + 1
            a.root.after(10, self._phase3_tick)
            return

        f_start = time.perf_counter()
        block_id = a.blocks[idx]["id"]
        view = a.block_views.get(block_id)
        if view and view.get("area"):
            area = view["area"]
            rel_start = del_[0]
            rel_end = del_[1]
            area.config(state="normal")
            area.focus_set()
            area.tag_remove("sel", "1.0", "end")
            area.mark_set("insert", f"1.0 + {rel_start} chars")
            area.tag_add("sel", f"1.0 + {rel_start} chars", f"1.0 + {rel_end} chars")
            area.delete(f"1.0 + {rel_start} chars", f"1.0 + {rel_end} chars")
            a._process_block_input(area, block_id)
            if area.winfo_exists():
                a.known_values[area] = area.get("1.0", "end-1c")
            a.root.update_idletasks()

        self.phase3_frames.append((time.perf_counter() - f_start) * 1000)
        self.phase3_deletes += 1
        self.block_idx = idx + 1
        a.bench_status_var.set(
            f"stress: Phase 3 delete {idx+1}/{min(len(content.deletes), len(a.blocks))}"
        )
        a.root.after(50, self._phase3_tick)

    def _verify(self):
        """Verify correctness and record result. Then switch to next backend or finish."""
        a = self.app
        actual_full = a.backend.text()
        expected_full = self.content.expected

        total_wall = (time.perf_counter() - self.phase2_t0) + \
                     (self.phase2_wall if hasattr(self, "phase2_wall") else 0) + \
                     (self.phase3_wall if hasattr(self, "phase3_wall") else 0)

        m = {
            "name": a.backend.name,
            "phase1": self.phase1_result,
            "phase2": {
                "wall": getattr(self, "phase2_wall", 0),
                "frames": self.phase2_frames,
                "edits": self.phase2_edits,
            },
            "phase3": {
                "wall": getattr(self, "phase3_wall", 0),
                "frames": self.phase3_frames,
                "deletes": self.phase3_deletes,
            },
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
            actual_snip = actual_full[diff_pos:diff_pos + 60]
            expected_snip = expected_full[diff_pos:diff_pos + 60]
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
            exp_body = expected_bodies[i]
            act_body = actual_full[actual_blocks[i].body_start:actual_blocks[i].body_end]
            if act_body == exp_body:
                m["correctness"]["details"].append(f"Block {i + 1} body: ✓ PASS")
            else:
                bd = -1
                for j in range(min(len(act_body), len(exp_body))):
                    if act_body[j] != exp_body[j]:
                        bd = j
                        break
                if bd == -1 and len(act_body) != len(exp_body):
                    bd = min(len(act_body), len(exp_body))
                es = exp_body[max(0, (bd or 0) - 5):min(len(exp_body), (bd or 0) + 45)]
                a_s = act_body[max(0, (bd or 0) - 5):min(len(act_body), (bd or 0) + 45)]
                m["correctness"]["details"].append(
                    f"Block {i + 1} body: ✗ FAIL at {bd or 'len'} "
                    f"expected={repr(es)} got={repr(a_s)}"
                )

        if len(expected_bodies) == len(actual_blocks):
            m["correctness"]["details"].append(f"Block count: ✓ PASS ({len(expected_bodies)})")
        else:
            m["correctness"]["details"].append(
                f"Block count: ✗ FAIL expected {len(expected_bodies)} got {len(actual_blocks)}"
            )

        m["correctness"]["pass"] = all("✓" in d for d in m["correctness"]["details"])
        self.results.append(m)

        # Format and add to lines
        self.lines.append(f"\n[{m['name']}]\n")
        self.lines.append(f"  total wall    : {m['totalWall']:.1f} ms\n")
        self.lines.append("\n  ── Phase 1: LLM Stream → Source ──\n")
        self.lines.append(f"    wall        : {m['phase1']['wall']:.1f} ms\n")
        self.lines.append(f"    chars       : {m['phase1']['chars']}\n")
        self.lines.append(f"    frames      : 0\n")
        self.lines.append("\n  ── Phase 2: Type into blocks ──\n")
        self.lines.append(f"    wall        : {m['phase2']['wall']:.1f} ms\n")
        self.lines.append(f"    edits       : {m['phase2']['edits']}\n")
        self.lines.append("\n  ── Phase 3: Delete text ──\n")
        self.lines.append(f"    wall        : {m['phase3']['wall']:.1f} ms\n")
        self.lines.append(f"    deletes     : {m['phase3']['deletes']}\n")
        self.lines.append("\n  ── Correctness ──\n")
        status_txt = "✓ ALL PASS" if m["correctness"]["pass"] else "✗ FAILURES"
        self.lines.append(f"    status      : {status_txt}\n")
        self.lines.append(f"    total chars : {m['correctness']['charsTotal']}\n")
        if m["correctness"]["charsDiff"] > 0:
            self.lines.append(f"    chars diff  : {m['correctness']['charsDiff']}\n")
        self.lines.append("    details     :\n")
        for d in m["correctness"]["details"]:
            self.lines.append(f"      {d}\n")

        self.kind_idx += 1

        if self.kind_idx >= len(self.kinds):
            self._finish()
        else:
            a.root.after(200, self._run_next_backend)

    def _finish(self):
        """Finished both backends. Show comparison and launch results popup."""
        a = self.app
        if len(self.results) == 2:
            r0, r1 = self.results[0], self.results[1]
            faster = r0["name"] if r0["totalWall"] < r1["totalWall"] else r1["name"]
            ratio = max(r0["totalWall"], r1["totalWall"]) / max(1e-6, min(r0["totalWall"], r1["totalWall"]))
            c0 = "all-pass" if r0["correctness"]["pass"] else "FAIL"
            c1 = "all-pass" if r1["correctness"]["pass"] else "FAIL"
            self.lines.append(f"\n==> faster total wall : {faster}  ({ratio:.2f}x)\n")
            self.lines.append(f"==> PieceTable correctness: {c0}  |  SyncPump correctness: {c1}\n")

        self.lines.append("\nDocument left in final state for inspection. Click Reset to restore demo.\n")
        a.bench_status_var.set("stress done")

        # Show results popup
        a._show_bench_output("".join(self.lines))
