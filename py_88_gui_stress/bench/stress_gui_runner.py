"""
Visual Stress Test runner for the Tkinter GUI (updated rust_88 style scenario).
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
from src.scanner import scan_structure


class StressGuiRunner:
    """Runs the updated rust_88-style stress scenario inside the GUI with progressive visual updates."""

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
        self.operation_errors: list[dict[str, str | int]] = []
        self.edit_count = 0
        self.overall_t0 = 0.0
        self.backend_t0 = 0.0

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
                tree = a.backend.tree()
                # Rust's visible block projection is scanner-backed: unfinished
                # or malformed fences stay in the diagnostic parse tree but do
                # not become editable cards. Keep the Tk stress display on the
                # same closed-fence view as egui and JS.
                text = a.backend.text()
                parsed_by_pos = {
                    (
                        int(block.get("openStart", 0)),
                        int(block.get("bodyStart", 0)),
                        int(block.get("bodyEnd", 0)),
                    ): block
                    for block in tree.get("blocks", [])
                }
                visible = []
                for index, block in enumerate(scan_structure(text)):
                    source = parsed_by_pos.get((block.open_start, block.body_start, block.body_end), {})
                    visible.append({
                        **source,
                        "id": source.get("id") or f"block:{index}",
                        "openStart": block.open_start,
                        "openEnd": block.open_end,
                        "bodyStart": block.body_start,
                        "bodyEnd": block.body_end,
                        "closeStart": block.close_start,
                        "closeEnd": block.close_end,
                        "name": block.name,
                        "unnamed": block.unnamed,
                        "mappingValid": True,
                        "_index": index,
                    })
                tree["blocks"] = visible
                a.tree = tree
                return
            except Exception:
                pass
        tree = chatml_parse(a.backend.text(), getattr(a, "tree", None))
        text = a.backend.text()
        parsed_by_pos = {
            (int(block.get("openStart", 0)), int(block.get("bodyStart", 0)), int(block.get("bodyEnd", 0))): block
            for block in tree.get("blocks", [])
        }
        visible = []
        for index, block in enumerate(scan_structure(text)):
            source = parsed_by_pos.get((block.open_start, block.body_start, block.body_end), {})
            visible.append({
                **source,
                "id": source.get("id") or f"block:{index}",
                "openStart": block.open_start,
                "openEnd": block.open_end,
                "bodyStart": block.body_start,
                "bodyEnd": block.body_end,
                "closeStart": block.close_start,
                "closeEnd": block.close_end,
                "name": block.name,
                "unnamed": block.unnamed,
                "mappingValid": True,
                "_index": index,
            })
        tree["blocks"] = visible
        a.tree = tree

    def _force_visual_sync(self) -> None:
        a = self.app
        try:
            text = a.backend.text()
            if hasattr(a, "_set_text_without_scroll") and hasattr(a, "source_text"):
                a._set_text_without_scroll(a.source_text, text)
            self._sync_tree()
            if hasattr(a, "_render_messages"):
                a._render_messages()
            if hasattr(a, "_render_blocks"):
                a._render_blocks()
            if hasattr(a, "_schedule_status"):
                a._schedule_status()
            a.root.update()
        except Exception:
            try:
                a.root.update_idletasks()
            except Exception:
                pass

    def _move_message_backend_agnostic(self, message_id: str, direction: int) -> None:
        """Match Rust SingleTextApp.move_message for text-only backends."""
        backend = self.app.backend
        if hasattr(backend, "move_message"):
            backend.move_message(message_id, direction)
            return
        text = backend.text()
        tree = chatml_parse(text)
        messages = tree.get("messages", [])
        index = next((i for i, msg in enumerate(messages) if msg.get("id") == message_id), None)
        if index is None:
            return
        other = index + direction
        if other < 0 or other >= len(messages):
            return
        first = messages[other] if direction < 0 else messages[index]
        second = messages[index] if direction < 0 else messages[other]
        a_start = int(first.get("openStart", 0))
        a_end = int(first.get("closeEnd", first.get("bodyEnd", 0))) if first.get("closed") else int(first.get("bodyEnd", 0))
        b_start = int(second.get("openStart", 0))
        b_end = int(second.get("closeEnd", second.get("bodyEnd", 0))) if second.get("closed") else int(second.get("bodyEnd", 0))
        if a_end > b_start:
            return
        between = text[a_end:b_start]
        swapped = text[b_start:b_end] + between + text[a_start:a_end]
        backend.apply_edit({"start": a_start, "end": b_end, "inserted": swapped})

    def _delete_message_backend_agnostic(self, message_id: str) -> None:
        """Match Rust SingleTextApp.delete_message for text-only backends."""
        backend = self.app.backend
        if hasattr(backend, "delete_message"):
            backend.delete_message(message_id)
            return
        text = backend.text()
        tree = chatml_parse(text)
        msg = next((item for item in tree.get("messages", []) if item.get("id") == message_id), None)
        if msg is None:
            return
        start = int(msg.get("openStart", 0))
        end = int(msg.get("closeEnd", msg.get("bodyEnd", 0))) if msg.get("closed") else int(msg.get("bodyEnd", 0))
        while end < len(text) and text[end] == "\n":
            end += 1
        backend.apply_edit({"start": start, "end": end, "inserted": ""})

    def _set_backend_buttons(self, kind: str) -> None:
        a = self.app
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

    def start(self):
        self._ensure_visual_panels()
        self.results.clear()
        self.lines.clear()
        self.kind_idx = 0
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
        # Each backend run starts a new document.  Do not carry parser IDs from
        # the previous backend into a text-only backend: duplicate recovered
        # IDs make the later move/delete operation target the wrong message.
        # This was the reason PieceTable/SyncPump could finish the visual run
        # with fewer block cards than MessageStore.
        try:
            a.tree = chatml_parse("")
            if hasattr(a, "active_message_id"):
                a.active_message_id = None
            if hasattr(a, "msg_collapse_override"):
                a.msg_collapse_override.clear()
            if hasattr(a, "block_collapse_override"):
                a.block_collapse_override.clear()
        except Exception:
            pass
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
                a.bench_status_var.set(f"stress: {kind} starting")
            if hasattr(a, "root"):
                a.root.update_idletasks()
        except Exception:
            pass

        self.backend_t0 = time.perf_counter()
        if self.overall_t0 == 0.0:
            self.overall_t0 = self.backend_t0

        self.op_idx = 0
        self.stream_sub_idx = 0
        self.frame_times = []
        self.operation_errors = []
        self.edit_count = 0
        self.scenario = build_full_scenario(self.scale)

        # Apply Load op first
        if self.scenario.ops and isinstance(self.scenario.ops[0], LoadOp):
            a.backend.reset(self.scenario.ops[0].text)
            self.op_idx = 1
            self.edit_count = 1

        self._force_visual_sync()

        # Schedule tick loop
        try:
            a.root.after(40, self._stress_tick)
        except Exception:
            self._stress_tick_sync()

    def _stress_tick(self):
        a = self.app
        if self.op_idx >= len(self.scenario.ops):
            self._finish_backend()
            return

        f_start = time.perf_counter()
        op = self.scenario.ops[self.op_idx]

        try:
            if isinstance(op, AppendMessageOp):
                # Use the same serialized append transaction as rust_88.  The
                # Tk app does not expose the Rust app's append_chat_message
                # method, and resetting the whole MessageBackend here used to
                # create divergent IDs/trailing gaps between GUI runtimes.
                text = a.backend.text()
                prefix = "" if not text or text.endswith("\n") else "\n"
                body = op.content if not op.content or op.content.endswith("\n") else op.content + "\n"
                addition = f"{prefix}{START}{op.role}\n{body}{END}\n"
                at = len(text)
                a.backend.apply_edit({"start": at, "end": at, "inserted": addition})
                self.edit_count += 1
                self.op_idx += 1
            elif isinstance(op, StreamIntoLastOp):
                chunks = op.chunks
                budget = 4  # chunk batch per tick
                start = self.stream_sub_idx
                end = min(start + budget, len(chunks))
                text = a.backend.text()
                tree = chatml_parse(text, getattr(a, "tree", None))
                messages = tree.get("messages", [])
                if messages:
                    last_msg = messages[-1]
                    body_end = last_msg.get("bodyEnd", 0)
                    current_end = body_end
                    for c in chunks[start:end]:
                        a.backend.apply_edit({"start": current_end, "end": current_end, "inserted": c})
                        current_end += len(c)
                self.stream_sub_idx = end
                self.edit_count += (end - start)
                if self.stream_sub_idx >= len(chunks):
                    self.op_idx += 1
                    self.stream_sub_idx = 0
            elif isinstance(op, EditMessageOp):
                text = a.backend.text()
                tree = chatml_parse(text, getattr(a, "tree", None))
                msgs = tree.get("messages", [])
                if op.index < len(msgs):
                    msg = msgs[op.index]
                    msg_id = msg.get("id", f"m:{op.index}")
                    body_start = msg.get("bodyStart", 0)
                    body_end = msg.get("bodyEnd", 0)
                    body = text[body_start:body_end] if body_start < body_end else ""
                    at = min(op.at, len(body))
                    if hasattr(a.backend, "edit_message_content"):
                        a.backend.edit_message_content(msg_id, at, at, op.text)
                    elif hasattr(a, "apply_message_body_edit"):
                        a.apply_message_body_edit(msg_id, at, at, op.text, False)
                    else:
                        a.backend.apply_edit({"start": body_start + at, "end": body_start + at, "inserted": op.text})
                self.edit_count += 1
                self.op_idx += 1
            elif isinstance(op, EditBlockBodyOp):
                blocks = a.backend.scan() if hasattr(a.backend, "scan") else []
                if op.index < len(blocks):
                    block = blocks[op.index]
                    body_start = getattr(block, "body_start", 0)
                    body_end = getattr(block, "body_end", 0)
                    body_len = body_end - body_start
                    at = min(op.at, body_len)
                    abs_pos = body_start + at
                    if hasattr(a.backend, "edit_block_body"):
                        a.backend.edit_block_body(getattr(block, "id", f"b:{op.index}"), at, at, op.text)
                    else:
                        a.backend.apply_edit({"start": abs_pos, "end": abs_pos, "inserted": op.text})
                self.edit_count += 1
                self.op_idx += 1
            elif isinstance(op, MoveMessageOp):
                text = a.backend.text()
                tree = chatml_parse(text, getattr(a, "tree", None))
                msgs = tree.get("messages", [])
                if op.index < len(msgs):
                    msg_id = msgs[op.index].get("id", f"m:{op.index}")
                    self._move_message_backend_agnostic(msg_id, op.by)
                self.edit_count += 1
                self.op_idx += 1
            elif isinstance(op, DeleteMessageOp):
                text = a.backend.text()
                tree = chatml_parse(text, getattr(a, "tree", None))
                msgs = tree.get("messages", [])
                if op.index < len(msgs):
                    msg_id = msgs[op.index].get("id", f"m:{op.index}")
                    self._delete_message_backend_agnostic(msg_id)
                self.edit_count += 1
                self.op_idx += 1
            else:
                self.op_idx += 1
        except Exception as exc:
            self.operation_errors.append({
                "op_index": self.op_idx,
                "op": type(op).__name__,
                "error": repr(exc),
            })
            self.op_idx += 1

        self.frame_times.append((time.perf_counter() - f_start) * 1000)
        self._force_visual_sync()

        try:
            if hasattr(a, "bench_status_var"):
                a.bench_status_var.set(f"stress: {self.kinds[self.kind_idx]} op {self.op_idx}/{len(self.scenario.ops)}")
            a.root.after(40, self._stress_tick)
        except Exception:
            self._stress_tick_sync()

    def _stress_tick_sync(self):
        while self.op_idx < len(self.scenario.ops):
            op = self.scenario.ops[self.op_idx]
            if isinstance(op, StreamIntoLastOp):
                for c in op.chunks:
                    text = self.app.backend.text()
                    tree = chatml_parse(text, getattr(self.app, "tree", None))
                    msgs = tree.get("messages", [])
                    if msgs:
                        end = msgs[-1].get("bodyEnd", 0)
                        self.app.backend.apply_edit({"start": end, "end": end, "inserted": c})
                self.op_idx += 1
                self.edit_count += len(op.chunks)
            else:
                self._stress_tick()
        self._finish_backend()

    def _finish_backend(self):
        a = self.app
        wall_ms = (time.perf_counter() - self.backend_t0) * 1000.0

        ref = RefModel()
        for op in self.scenario.ops:
            ref.apply(op)
        expected_text = ref.serialize()
        actual_text = a.backend.text()
        ok = (actual_text == expected_text and not self.operation_errors)

        expected_tree = chatml_parse(expected_text)
        actual_tree = chatml_parse(actual_text)
        mismatch_at = next(
            (index for index, (left, right) in enumerate(zip(expected_text, actual_text)) if left != right),
            min(len(expected_text), len(actual_text)),
        )
        if len(expected_text) != len(actual_text) and mismatch_at == min(len(expected_text), len(actual_text)):
            mismatch_at = min(len(expected_text), len(actual_text))
        failure = None
        if not ok:
            failure = {
                "mismatch_at": mismatch_at,
                "expected_snippet": expected_text[mismatch_at:mismatch_at + 100],
                "actual_snippet": actual_text[mismatch_at:mismatch_at + 100],
                "expected_chars": len(expected_text),
                "actual_chars": len(actual_text),
                "expected_messages": len(expected_tree.get("messages", [])),
                "actual_messages": len(actual_tree.get("messages", [])),
                "expected_tree_blocks": len(expected_tree.get("blocks", [])),
                "actual_tree_blocks": len(actual_tree.get("blocks", [])),
                "expected_diagnostics": list(expected_tree.get("diagnostics", [])),
                "actual_diagnostics": list(actual_tree.get("diagnostics", [])),
                "operation_errors": list(self.operation_errors),
            }

        name = getattr(a.backend, "name", None) or self.kinds[min(self.kind_idx, len(self.kinds) - 1)]
        ordered = sorted(self.frame_times) if self.frame_times else [0.0]
        p95 = ordered[min(len(ordered) - 1, int(len(ordered) * 0.95))]

        m = {
            "name": name,
            "totalWall": wall_ms,
            "edits": self.edit_count,
            "p95Frame": p95,
            "correctness": ok,
            "failure": failure,
        }
        self.results.append(m)

        self.lines.append(f"\n[Stress — {name}]\n")
        self.lines.append(f"  total wall : {wall_ms:.1f} ms\n")
        self.lines.append(f"  edits      : {self.edit_count}\n")
        self.lines.append(f"  p95 frame  : {p95:.2f} ms\n")
        self.lines.append(f"  correctness: {'✓ PASS' if ok else '✗ FAIL'}\n")
        if failure:
            self.lines.append("  failure details:\n")
            self.lines.append(f"    mismatch at: {failure['mismatch_at']}\n")
            self.lines.append(f"    expected chars/messages/blocks: {failure['expected_chars']}/{failure['expected_messages']}/{failure['expected_tree_blocks']}\n")
            self.lines.append(f"    actual chars/messages/blocks:   {failure['actual_chars']}/{failure['actual_messages']}/{failure['actual_tree_blocks']}\n")
            self.lines.append(f"    expected: {failure['expected_snippet']!r}\n")
            self.lines.append(f"    actual:   {failure['actual_snippet']!r}\n")
            if failure["actual_diagnostics"]:
                self.lines.append(f"    diagnostics: {failure['actual_diagnostics']}\n")
            if failure["operation_errors"]:
                self.lines.append(f"    operation errors: {failure['operation_errors']}\n")

        self.kind_idx += 1
        if self.kind_idx >= len(self.kinds):
            self._finish()
        else:
            try:
                a.root.after(100, self._run_next_backend)
            except Exception:
                self._run_next_backend()

    def _finish(self):
        a = self.app
        if self.results:
            fastest = min(self.results, key=lambda r: r["totalWall"])
            slowest = max(self.results, key=lambda r: r["totalWall"])
            ratio = slowest["totalWall"] / max(1e-6, fastest["totalWall"])
            self.lines.append(f"\n==> faster total wall : {fastest['name']} ({ratio:.2f}x vs slowest)\n")
            for r in self.results:
                status = "all-pass" if r["correctness"] else "FAIL"
                self.lines.append(f"==> {r['name']} correctness: {status}\n")
        self.lines.append("\nDocument left in final state. Click Reset to restore.\n")
        try:
            if hasattr(a, "bench_status_var"):
                a.bench_status_var.set("stress done")
            if hasattr(a, "_show_bench_output"):
                a._show_bench_output("".join(self.lines))
        except Exception:
            print("".join(self.lines))
