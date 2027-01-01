"""
Visual Stress Test runner for the Tkinter GUI.

Matches rust_88 exactly: uses StressScenario (Load, AppendMessage,
StreamIntoLast, EditMessage, EditBlockBody, MoveMessage, DeleteMessage)
and verifies against RefModel. No legacy 3-phase model.
"""

from __future__ import annotations

import time
from typing import Any

from bench.stress_scenario import (
    build_full_scenario,
    StressScenario,
    RefModel,
    LoadOp,
    AppendMessageOp,
    StreamIntoLastOp,
    EditMessageOp,
    EditBlockBodyOp,
    MoveMessageOp,
    DeleteMessageOp,
)
from src.chatml_parser import END, START, parse as chatml_parse


class StressGuiRunner:
    """Runs the same scenario as rust_88 stress_scenario inside the GUI."""

    def __init__(self, app, scale: int, make_backend):
        self.app = app
        self.scale = scale
        self.make_backend = make_backend
        self.scenario = build_full_scenario(scale)
        self.kind_idx = 0
        self.kinds = [kind for kind in ("message", "piece", "slot")]
        self.results: list[dict] = []
        self.lines: list[str] = []

        self.op_idx = 0
        self.stream_sub_idx = 0
        self.frame_times: list[float] = []
        self.edit_count = 0
        self.overall_t0 = 0.0
        self.phase_result: dict[str, Any] = {}

    # ── GUI helpers ────────────────────────────────────────────────────

    def _ensure_visual_panels(self) -> None:
        a = self.app
        wanted = {"source", "messages", "blocks"}
        if not wanted.issubset(getattr(a, "visible_panels", set())):
            if hasattr(a, "visible_panels"):
                a.visible_panels.update(wanted)
            try:
                if hasattr(a, "_apply_panel_layout"):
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

    def _force_visual_sync(self) -> None:
        a = self.app
        try:
            text = a.backend.text()
            if hasattr(a, "_set_text_without_scroll"):
                a._set_text_without_scroll(getattr(a, "source_text", None) or text, text)
            self._sync_tree()
            if hasattr(a, "_sync_message_cards"):
                a._sync_message_cards(text)
            if hasattr(a, "_sync_block_cards"):
                a._sync_block_cards(text, force=False)
            if hasattr(a, "_schedule_status"):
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
            if hasattr(a, "_sync_label_var"):
                a._sync_label_var()
        except Exception:
            try:
                if hasattr(a, "backend_name_var"):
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
            if hasattr(a, "backend_kind"):
                a.backend_kind.set(kind)
        except Exception:
            pass
        a.backend = self.make_backend(kind)
        try:
            if hasattr(a, "projections"):
                a.projections = a._new_projection_manager()
            if hasattr(a, "explorer"):
                a.explorer.backend = a.backend
                if hasattr(a.explorer, "registry") and hasattr(a, "projections"):
                    a.explorer.registry = a.projections.files
        except Exception:
            pass
        self._set_backend_buttons(kind)

        try:
            if hasattr(a, "bench_status_var"):
                a.bench_status_var.set(f"stress: {kind} start")
            if hasattr(a, "root"):
                a.root.update_idletasks()
        except Exception:
            pass

        self.overall_t0 = time.perf_counter()
        self.op_idx = 0
        self.stream_sub_idx = 0
        self.edit_count = 0
        self.frame_times = []
        self.results.clear()
        self.lines.clear()
        self.scenario = build_full_scenario(self.scale)

        # Apply Load op first
        self._execute_op(self.scenario.ops[0])
        self.op_idx = 1

        # Schedule first tick for remaining ops
        try:
            a.root.after(100, self._stress_tick)
        except Exception:
            self._stress_tick_sync()

    def _execute_op(self, op) -> bool:
        a = self.app
        try:
            if isinstance(op, LoadOp):
                a.backend.reset(op.text)
                return True
            elif isinstance(op, AppendMessageOp):
                # Use the app's message append if available, else direct backend
                if hasattr(a, "append_chat_message"):
                    a.append_chat_message(op.role, op.content, object())
                else:
                    # Direct backend: append ChatML message text
                    source = a.backend.text()
                    addition = f"\n{START}{op.role}\n{op.content}\n{END}\n" if source else f"{START}{op.role}\n{op.content}\n{END}\n"
                    if source and not source.endswith("\n"):
                        source += "\n"
                    source += addition
                    a.backend.reset(source)
                return True
            elif isinstance(op, StreamIntoLastOp):
                # Apply chunks in batches; handled by tick loop
                self.stream_sub_idx = 0
                self.current_stream_chunks = op.chunks
                return False  # Handled incrementally
            elif isinstance(op, EditMessageOp):
                if hasattr(a, "apply_message_body_edit"):
                    # Need message id from current tree
                    text = a.backend.text()
                    tree = chatml_parse(text, getattr(a, "tree", None))
                    msg = tree.get("messages", [{}])[op.index] if op.index < len(tree.get("messages", [])) else None
                    if msg:
                        msg_id = msg.get("id", f"m:{op.index}")
                        body_start = msg.get("body_start", 0)
                        body_end = msg.get("body_end", 0)
                        body = text[body_start:body_end] if body_start < body_end else ""
                        at = min(op.at, len(body))
                        a.apply_message_body_edit(msg_id, at, at, op.text, False)
                else:
                    # Direct backend edit
                    pass
                return True
            elif isinstance(op, EditBlockBodyOp):
                blocks = a.backend.scan() if hasattr(a.backend, "scan") else []
                if op.index < len(blocks):
                    block = blocks[op.index]
                    start = getattr(block, "body_start", 0) + op.at
                    a.backend.apply_edit({"start": start, "end": start, "inserted": op.text})
                return True
            elif isinstance(op, MoveMessageOp):
                if hasattr(a, "move_message"):
                    text = a.backend.text()
                    tree = chatml_parse(text, getattr(a, "tree", None))
                    if op.index < len(tree.get("messages", [])):
                        msg_id = tree["messages"][op.index].get("id", f"m:{op.index}")
                        a.move_message(msg_id, op.by)
                return True
            elif isinstance(op, DeleteMessageOp):
                if hasattr(a, "delete_message"):
                    text = a.backend.text()
                    tree = chatml_parse(text, getattr(a, "tree", None))
                    if op.index < len(tree.get("messages", [])):
                        msg_id = tree["messages"][op.index].get("id", f"m:{op.index}")
                        a.delete_message(msg_id)
                return True
        except Exception:
            pass
        return True

    # ── tick cycle matching rust stress_tick ───────────────────────────

    def _stress_tick(self):
        if self.op_idx >= len(self.scenario.ops):
            self._finish_stress()
            return

        op = self.scenario.ops[self.op_idx]
        f_start = time.perf_counter()

        if isinstance(op, StreamIntoLastOp):
            chunks = op.chunks
            a = self.app
            try:
                text = a.backend.text()
                tree = chatml_parse(text, getattr(a, "tree", None))
                messages = tree.get("messages", [])
                if messages:
                    last_msg = messages[-1]
                    body_start = last_msg.get("body_start", 0)
                    body_end = last_msg.get("body_end", 0)
                    # Apply chunks sequentially at body_end
                    current_end = body_end
                    for chunk in chunks:
                        a.backend.apply_edit({"start": current_end, "end": current_end, "inserted": chunk})
                        current_end += len(chunk)
            except Exception:
                pass
            # Consume all chunks at once (like rust batch handling)
            self.stream_sub_idx = 0
            self.edit_count += len(chunks)
            # Skip to next op after consuming stream
            self.op_idx += 1
            # Schedule next tick for remaining ops
            try:
                a.root.after(80, self._stress_tick)
            except Exception:
                pass
        else:
            self._execute_op(op)
            self.op_idx += 1
            self.edit_count += 1

        self.frame_times.append((time.perf_counter() - f_start) * 1000)
        self._force_visual_sync()

        # Schedule next tick (throttled like rust ~8 edits per tick)
        try:
            a.root.after(80, self._stress_tick)
        except Exception:
            pass

    # ── verification matching rust finish_stress ─────────────────────────

    def _finish_stress(self):
        a = self.app
        wall_ms = (time.perf_counter() - self.overall_t0) * 1000.0 if self.overall_t0 else 0.0

        scenario = self.scenario
        # Replay all ops on RefModel for exact end-to-end verification
        ref = RefModel()
        for op in scenario.ops:
            ref.apply(op)
        expected_text = ref.serialize()
        actual_text = a.backend.text()
        ok = (actual_text == expected_text)

        out = f"\n[Stress — {scenario.label}]\n  backend : {getattr(a.backend, 'name', 'unknown')}\n  edits   : {scenario.total_edits()}\n  wall    : {wall_ms:.2f} ms\n  correctness : {'✓ PASS' if ok else '✗ FAIL'}\n"
        self.results.append({
            "label": scenario.label,
            "kind": getattr(a.backend, "name", "unknown"),
            "wall_ms": wall_ms,
            "correctness": ok,
            "output": out,
        })
        self.lines.append(out)
        self._append_result_lines({
            "name": getattr(a.backend, "name", "unknown"),
            "phase1": self.phase_result,
            "phase2": {"wall": 0, "frames": self.frame_times, "edits": self.edit_count},
            "phase3": {"wall": 0, "frames": [], "deletes": 0},
            "totalWall": wall_ms,
            "correctness": {"pass": ok, "charsTotal": 0, "charsDiff": 0, "details": ["Full document text: ✓ PASS (exact match)" if ok else "Full document text: ✗ FAIL"],
            },
        })
        self.op_idx = len(scenario.ops)

        # Advance to next backend or finish
        self.kind_idx += 1
        if self.kind_idx >= len(self.kinds):
            try:
                a.root.after(50, self._finish)
            except Exception:
                self._finish()
        else:
            try:
                a.root.after(100, self._run_next_backend)
            except Exception:
                self._run_next_backend()

    def _append_result_lines(self, m: dict) -> None:
        self.lines.append(f"\n[{m['name']}]\n")
        self.lines.append(f"  total wall    : {m['totalWall']:.1f} ms\n")
        self.lines.append("  ── Phase 1: Load ChatML message ──\n")
        self.lines.append(f"    wall        : {m['phase1'].get('wall', 0):.1f} ms\n")
        self.lines.append("  ── Phase 2: Edit / Stream ops ──\n")
        self.lines.append(f"    edits       : {m['phase2'].get('edits', 0)}\n")
        if m['phase2'].get('frames', []):
            frames = m['phase2']['frames']
            ordered = sorted(frames)
            p95 = ordered[min(len(ordered)-1, int(len(ordered)*0.95))]
            self.lines.append(f"    p95 frame   : {p95:.2f} ms\n")
        self.lines.append("  ── Phase 3: Final verification ──\n")
        self.lines.append(f"    wall        : {m['phase3'].get('wall', 0):.1f} ms\n")
        self.lines.append("  ── Correctness ──\n")
        self.lines.append(f"    status      : {'✓ ALL PASS' if m['correctness']['pass'] else '✗ FAILURES'}\n")
        for d in m['correctness'].get('details', []):
            self.lines.append(f"      {d}\n")

    def _finish(self):
        a = self.app
        if self.results:
            self.lines.append(f"\n==> faster total wall : {self.results[-1]['label']} ({self.results[-1]['wall_ms']:.2f} ms)\n")
            for r in self.results:
                status = "all-pass" if r['correctness'] else "FAIL"
                self.lines.append(f"==> {r['label']} correctness: {status}\n")
        self.lines.append("\nDocument left in final state. Click Reset to restore.\n")
        try:
            if hasattr(a, "bench_status_var"):
                a.bench_status_var.set("stress done")
            if hasattr(a, "_show_bench_output"):
                a._show_bench_output("".join(self.lines))
        except Exception:
            print("".join(self.lines))
