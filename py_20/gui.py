#!/usr/bin/env python3
"""
SingleText.py – tkinter GUI front-end for the Python sync backends.

Faithful port of jsAG8/app.js:
  * swappable backend (PieceTable / SyncPump)
  * source editor + block projections
  * backend / system benchmark panel
  * layout modes (source / split / blocks)

Run with:  python py/gui.py
"""

from __future__ import annotations

import random
import time
import threading
from typing import Any, Callable, Dict, Optional

import tkinter as tk
from tkinter import ttk

from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from bench.stress_content import build_stress_content, build_expected_block_bodies
from bench.stress_gui_runner import StressGuiRunner


# ──────────────────────────── sample / defaults ─────────────────────────────

SAMPLE = "\n".join(
    [
        "# SingleText demo",
        "",
        "Overview",
        "```",
        "Type here. Each edit is patched into the shared document without reparsing.",
        "```",
        "",
        "Performance notes",
        "```",
        "The source and block editors are projections over one swappable sync backend.",
        "Toggle the backend in the top bar to compare direct vs pumped sync.",
        "```",
        "",
        "```",
        "This block is unnamed because a blank line sits before its opening fence.",
        "```",
        "",
    ]
)

BACKENDS: Dict[str, Callable[[], Any]] = {
    "piece": lambda: PieceBackend(),
    "slot": lambda: SlotBackend(),
}


# ──────────────────────────── helpers ───────────────────────────────────────


def fallback_diff(old: str, new: str):
    start = 0
    shortest = min(len(old), len(new))
    while start < shortest and old[start] == new[start]:
        start += 1
    old_end = len(old)
    new_end = len(new)
    while old_end > start and new_end > start and old[old_end - 1] == new[new_end - 1]:
        old_end -= 1
        new_end -= 1
    return {"start": start, "end": old_end, "inserted": new[start:new_end]}


def derive_delta(before: Optional[Dict[str, Any]], known: str, current: str) -> Dict[str, Any]:
    if not before:
        return fallback_diff(known, current)
    return fallback_diff(before["value"], current)


# ──────────────────────────── model-side sampler ────────────────────────────


def buildTokens(token_count: int) -> str:
    snippets = [
        '  console.log("Processing batch chunk...");\n',
        '  const status = await db.save();\n',
        '  if (!status.ok) throw new Error("Sync failed");\n',
        '  // stream token update inside buffer\n',
        '  let revised = model.serialize();\n',
        '  return revised;\n',
    ]
    tokens = []
    si = 0
    while len(tokens) < token_count:
        for ch in snippets[si % len(snippets)]:
            tokens.append(ch)
            if len(tokens) >= token_count:
                break
        si += 1
    return "".join(tokens[:token_count])


def model_edit_stream(
    backend,
    total_chars: int,
    per_token: int,
    mode: str = "stream",
    block_count: int = 8,
    approx_chars: int = 40000,
    progress_callback=None,
):
    log: list[str] = []
    if mode == "paste":
        code_line = "const value = compute(items.map((x) => x.id)).reduce((a, b) => a + b, 0);\n"
        per_block = max(1, approx_chars // max(1, block_count) // len(code_line))
        parts = []
        for b in range(block_count):
            parts.append(f"Section {b + 1} - generated module")
            parts.append("```")
            parts.append(f"// language: js - block {b + 1}")
            for i in range(per_block):
                line = code_line.replace("value", f"v{b}_{i}")
                parts.append(line.rstrip("\n"))
            parts.append("```")
            parts.append("")
        doc = "\n".join(parts)
        t0 = time.perf_counter()
        backend.reset(doc)
        wall = (time.perf_counter() - t0) * 1000
        blks = backend.scan()
        return {
            "workload": "paste",
            "backend": backend.name,
            "wall_ms": wall,
            "time_to_cards_ms": wall,
            "doc_len": len(doc),
            "block_count": block_count,
            "blocks_found": len(blks),
            "final_len": len(backend.text()),
        }, log

    # stream
    t0 = time.perf_counter()
    backend.reset(SAMPLE)
    blks = backend.scan()
    target = blks[0] if blks else None
    delivered = 0
    tokens = list("x" * total_chars)
    frames = 0
    max_ms = 0.0
    janky = 0
    lost = 0
    frame_times: list[float] = []
    start_len = len(backend.text())

    while delivered < len(tokens):
        f_start = time.perf_counter()
        chunk = "".join(tokens[delivered : delivered + per_token])
        delivered += per_token
        if not target:
            lost += len(chunk)
            frames += 1
            continue
        try:
            if hasattr(backend, "pump"):
                backend.pump.drain()
            backend.apply_edit(
                {"start": target.body_end, "end": target.body_end, "inserted": chunk}
            )
        except Exception:
            lost += len(chunk)
        frames += 1
        dt = (time.perf_counter() - f_start) * 1000
        frame_times.append(dt)
        if dt > 16.7:
            janky += 1
        if dt > max_ms:
            max_ms = dt
        if progress_callback and delivered % 400 == 0:
            progress_callback(f"  streaming: {delivered}/{total_chars} chars added\n", backend)

    if hasattr(backend, "pump"):
        try:
            while backend.pump.depth:
                backend.pump.drain()
        except Exception:
            pass
    wall = (time.perf_counter() - t0) * 1000
    grew = len(backend.text()) - start_len
    p95_ms = 0.0
    if frame_times:
        frame_times.sort()
        p95_idx = min(len(frame_times) - 1, int(0.95 * len(frame_times)))
        p95_ms = frame_times[p95_idx]
    return {
        "workload": "stream",
        "backend": backend.name,
        "wall_ms": wall,
        "frames": frames,
        "per_token": per_token,
        "chars_per_sec": (total_chars / wall) * 1000 if wall > 0 else 0,
        "med_frame": frame_times[len(frame_times) // 2] if frame_times else 0,
        "p95_frame": p95_ms,
        "max_frame": max_ms,
        "janky_frames": janky,
        "offered": total_chars,
        "grew": grew,
        "lost": lost,
        "blocks": len(backend.scan()),
        "final_len": len(backend.text()),
    }, log


# ──────────────────────────── main application ──────────────────────────────


class SingleTextApp:
    def __init__(self, root: tk.Tk):
        self.root = root
        root.title("SingleText – swappable sync")
        root.minsize(900, 600)

        # state
        self.backend_kind = tk.StringVar(value="piece")
        self.backend = BACKENDS["piece"]()
        self.block_views: Dict[str, Dict[str, Any]] = {}
        self.before_states: Dict[Any, Dict[str, Any]] = {}
        self.known_values: Dict[Any, str] = {}
        self.stats_patches = 0
        self.proj_after: Optional[str] = None
        self.status_after: Optional[str] = None
        self.save_after: Optional[str] = None
        self.layout_mode = tk.StringVar(value="split")
        self.source_width_fraction = 0.57
        self._updating = False
        #self._last_split_fraction = 0.57

        # blocks are kept as plain dicts to avoid dataclass/dict coupling
        self.blocks: list[Dict[str, Any]] = []
        self._prev_block_ids: list[str] = []
        self._sync_blocks()

        # build UI
        self._build_topbar()
        self._build_workspace()
        self.root.update()
        width = self.workspace.winfo_width()
        if width > 1:
            pos = int(self.workspace.tk.call(self.workspace._w, "sash", "coord", 0)[0])
            self.source_width_fraction = max(0.28, min(0.76, pos / width))
        #    self._last_split_fraction = self.source_width_fraction
        self._build_statusbar()
        self._bind_keys()

        # init doc
        self._reset_document()
        self._schedule_status()
        self._schedule_save()

    def _sync_blocks(self):
        raw = list(self.backend.scan())
        self.blocks = []
        for b in raw:
            if isinstance(b, dict):
                self.blocks.append(b)
            else:
                self.blocks.append(
                    {
                        "id": getattr(b, "id", ""),
                        "name": getattr(b, "name", "Unnamed block") or "Unnamed block",
                        "unnamed": getattr(b, "unnamed", True),
                        "body_start": getattr(b, "body_start", 0),
                        "body_end": getattr(b, "body_end", 0),
                        "open_start": getattr(b, "open_start", 0),
                        "mapping_valid": getattr(b, "mapping_valid", False),
                        "_index": getattr(b, "_index", 0),
                    }
                )

    # ───────────────────────── UI construction ────────────────────────────

    def _build_topbar(self):
        top = tk.Frame(self.root, height=66, bg="#fbfaf5")
        top.pack(fill="x")
        top.pack_propagate(False)

        brand = tk.Frame(top, bg="#fbfaf5")
        brand.pack(side="left", fill="y")
        tk.Label(brand, text="SingleText", font=("Inter", 16, "bold"), bg="#fbfaf5").pack(
            anchor="w", padx=16, pady=(12, 0)
        )
        tk.Label(
            brand,
            text="swappable sync",
            font=("ui-monospace", 8),
            fg="#77776d",
            bg="#fbfaf5",
        ).pack(anchor="w", padx=16)

        actions = tk.Frame(top, bg="#fbfaf5")
        actions.pack(side="right", fill="y")

        self.sync_label_var = tk.StringVar(value="Pumped sync" if self.backend_kind.get() == "slot" else "Direct sync")
        tk.Label(
            actions,
            textvariable=self.sync_label_var,
            font=("ui-monospace", 9),
            fg="#77776d",
            bg="#fbfaf5",
        ).pack(side="right", padx=(0, 12))

        backend_frame = tk.Frame(actions, bg="#fbfaf5")
        backend_frame.pack(side="right", padx=8)
        tk.Label(backend_frame, text="SYNC BACKEND", font=("ui-monospace", 8), fg="#77776d", bg="#fbfaf5").pack()
        sw = tk.Frame(backend_frame, bg="#fbfaf5")
        sw.pack()
        for kind in ("piece", "slot"):
            b = tk.Radiobutton(
                sw,
                text=kind.capitalize(),
                variable=self.backend_kind,
                value=kind,
                indicatoron=0,
                width=10,
                command=self._switch_backend,
            )
            b.pack(side="left", padx=1)

        layout_frame = tk.Frame(actions, bg="#fbfaf5")
        layout_frame.pack(side="right", padx=8)
        for i, m in enumerate(("source", "split", "blocks")):
            b = tk.Radiobutton(
                layout_frame,
                text=m.capitalize(),
                variable=self.layout_mode,
                value=m,
                indicatoron=0,
                width=6,
                command=self._apply_layout,
            )
            b.pack(side="left", padx=1)

        for label, cmd in [
            ("Reset", self._reset_document),
            ("New block", self._append_block),
        ]:
            tk.Button(
                actions, text=label, command=cmd, font=("ui-monospace", 9), relief="flat"
            ).pack(side="right", padx=1, pady=8)

        self._build_bench_bar()

    def _build_bench_bar(self):
        bar = tk.Frame(self.root, height=32, bg="#f4f2eb")
        bar.pack(fill="x")
        bar.pack_propagate(False)

        tk.Label(bar, text="BENCH", font=("ui-monospace", 8, "bold"), fg="#77776d", bg="#f4f2eb").pack(side="left", padx=(16, 8))

        tk.Label(bar, text="Scenario", font=("ui-monospace", 8), fg="#171713", bg="#f4f2eb").pack(side="left")
        self.bench_scenario_var = tk.StringVar(value="typing")
        tk.OptionMenu(bar, self.bench_scenario_var, "stream", "paste", "stress", "typing", "llm1", "llm5", "firehose", "swap").pack(side="left", padx=(4, 12))

        tk.Label(bar, text="Tokens", font=("ui-monospace", 8), fg="#171713", bg="#f4f2eb").pack(side="left")
        self.bench_tokens_var = tk.StringVar(value="4000")
        tk.Entry(bar, textvariable=self.bench_tokens_var, width=8, font=("ui-monospace", 9)).pack(side="left", padx=(4, 12))

        tk.Label(bar, text="Mode", font=("ui-monospace", 8), fg="#171713", bg="#f4f2eb").pack(side="left")
        self.bench_mode_var = tk.StringVar(value="system")
        tk.OptionMenu(bar, self.bench_mode_var, "backend", "system").pack(side="left", padx=(4, 12))

        tk.Label(bar, text="Chars/token", font=("ui-monospace", 8), fg="#171713", bg="#f4f2eb").pack(side="left")
        self.bench_batch_var = tk.StringVar(value="4")
        tk.Entry(bar, textvariable=self.bench_batch_var, width=6, font=("ui-monospace", 9)).pack(side="left", padx=(4, 12))

        self.bench_status_var = tk.StringVar(value="idle")
        tk.Label(bar, textvariable=self.bench_status_var, font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb").pack(side="left", padx=(0, 12))

        tk.Label(bar, text="Scale", font=("ui-monospace", 8), fg="#171713", bg="#f4f2eb").pack(side="left", padx=(0, 2))
        self.stress_scale_var = tk.StringVar(value="2")
        tk.Spinbox(bar, from_=1, to=5, textvariable=self.stress_scale_var, width=3, font=("ui-monospace", 9)).pack(side="left", padx=(0, 8))
        tk.Button(bar, text="▶ Stress Test", command=self._run_stress_visual,
               bg="#ff5b35", fg="white", relief="flat", padx=12,
               font=("ui-monospace", 9, "bold")).pack(side="right", padx=(0, 4))
        tk.Button(bar, text="Run both backends", command=self._run_bench_streaming, bg="#171713", fg="white", relief="flat", padx=12, font=("ui-monospace", 9)).pack(side="right", padx=(0, 16))

    def _build_workspace(self):
        self.workspace = tk.PanedWindow(
            self.root,
            orient="horizontal",
            sashwidth=7,
            bg="#d9f44a",
        )
        self.workspace.pack(fill="both", expand=True)

        source_pane = tk.Frame(self.workspace, bg="#fbfaf5")
        self.source_pane = source_pane
        self.workspace.add(source_pane, minsize=1, width=int(900 * self.source_width_fraction))

        tk.Label(
            source_pane,
            text="01  Shared source",
            font=("ui-monospace", 9, "bold"),
            anchor="w",
            bg="#fbfaf5",
        ).pack(fill="x", padx=16, pady=(8, 0))
        self.source_text = tk.Text(
            source_pane,
            wrap="none",
            font=("SFMono-Regular", 13),
            bg="#fbfaf5",
            fg="#171713",
            insertbackground="#ff5b35",
            padx=16,
            pady=8,
        )
        self.source_text.pack(fill="both", expand=True)
        self.known_values[self.source_text] = ""
        self.source_text.bind("<<Modified>>", self._on_source_modified)
        self.source_text.bind("<Key>", self._on_source_key, add="+")
        self.source_text.bind("<Button-1>", lambda e: self._schedule_cursor(), add="+")
        self.source_text.bind("<Motion>", lambda e: self._schedule_cursor(), add="+")

        blocks_pane = tk.Frame(self.workspace, bg="#f4f2eb")
        self.blocks_pane = blocks_pane
        self.workspace.add(blocks_pane, minsize=1, width=int(900 * (1 - self.source_width_fraction)))

        tk.Label(
            blocks_pane,
            text="02  Block projections",
            font=("ui-monospace", 9, "bold"),
            anchor="w",
            bg="#f4f2eb",
        ).pack(fill="x", padx=16, pady=(8, 0))
        self.scan_note_var = tk.StringVar(value="scan idle")
        tk.Label(
            blocks_pane,
            textvariable=self.scan_note_var,
            font=("ui-monospace", 8),
            fg="#77776d",
            bg="#f4f2eb",
        ).pack(fill="x", padx=16)

        self.blocks_canvas = tk.Canvas(blocks_pane, bg="#f4f2eb", highlightthickness=0)
        self.blocks_inner = tk.Frame(self.blocks_canvas, bg="#f4f2eb")
        self.blocks_inner.bind(
            "<Configure>",
            lambda e: self.blocks_canvas.configure(scrollregion=self.blocks_canvas.bbox("all")),
        )
        self.blocks_canvas.create_window((0, 0), window=self.blocks_inner, anchor="nw")
        vsb = ttk.Scrollbar(blocks_pane, orient="vertical", command=self.blocks_canvas.yview)
        self.blocks_canvas.configure(yscrollcommand=vsb.set)
        vsb.pack(side="right", fill="y")
        self.blocks_canvas.pack(fill="both", expand=True)

        self.empty_label = tk.Label(
            self.blocks_inner,
            text="No blocks yet\nAdd a fenced block to the source.",
            justify="center",
            fg="#77776d",
            bg="#f4f2eb",
            font=("ui-monospace", 10),
        )
        self.empty_label.place(relx=0.5, rely=0.5, anchor="center")

    def _build_statusbar(self):
        self.statusbar = tk.Frame(self.root, height=30, bg="#171713")
        self.statusbar.pack(fill="x", side="bottom")
        self.statusbar.pack_propagate(False)

        self.buffer_var = tk.StringVar(value="piece buffer")
        self.doc_var = tk.StringVar(value="0 chars")
        self.block_var = tk.StringVar(value="0 blocks")
        self.patch_var = tk.StringVar(value="0 patches")
        self.cursor_var = tk.StringVar(value="cursor 0")
        self.save_var = tk.StringVar(value="local")
        self.bench_status_var = tk.StringVar(value="bench idle")

        for text, var, color, side in [
            ("BUFFER", self.buffer_var, "#d9f44a", "left"),
            ("DOC", self.doc_var, "#f4f2eb", "left"),
            ("BLOCKS", self.block_var, "#f4f2eb", "left"),
            ("PATCHES", self.patch_var, "#f4f2eb", "left"),
            ("CURSOR", self.cursor_var, "#f4f2eb", "right"),
            ("SAVE", self.save_var, "#f4f2eb", "right"),
            ("BENCH", self.bench_status_var, "#77776d", "right"),
        ]:
            tk.Label(
                self.statusbar,
                textvariable=var,
                font=("ui-monospace", 8),
                fg=color,
                bg="#171713",
            ).pack(side=side, padx=(0 if side == "left" else 12, 12))

    def _bind_keys(self):
        for i, m in enumerate(("source", "split", "blocks"), start=1):
            self.root.bind(f"<Control-Key-{i}>", lambda e, mode=m: (self.layout_mode.set(mode), self._apply_layout()))
        self.root.bind("<Control-s>", self._save_now)
        self.workspace.bind("<ButtonRelease-1>", self._update_split_fraction)

    # ───────────────────────── backend switching ──────────────────────────

    def _switch_backend(self):
        kind = self.backend_kind.get()
        text = self.source_text.get("1.0", "end-1c")
        self.backend = BACKENDS[kind]()
        self.backend.reset(text)
        self.stats_patches = 0
        self._sync_label_var()
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self.before_states.pop(self.source_text, None)
        self._refresh_blocks_from_backend()
        self._schedule_status()
        self._schedule_save()

    def _sync_label_var(self):
        kind = self.backend_kind.get()
        self.sync_label_var.set("Pumped sync" if kind == "slot" else "Direct sync")

    # ─────────────────────── layout modes ─────────────────────────────────

    def _apply_layout(self):
        """Move the sash inside the *current* allocation; never request space.

        The former implementation placed the sash at ``workspace.width`` while
        the hidden pane still had a 200px minimum. Tk then enlarged the toplevel
        to satisfy that impossible geometry.  Keeping both minima at one pixel
        and clamping every placement makes repeated mode changes size-neutral.
        """
        self.root.after_idle(self._place_layout_sash)

    def _place_layout_sash(self):
        width = self.workspace.winfo_width()
        if width <= 1 or len(self.workspace.panes()) < 2:
            return
        sash = max(1, int(self.workspace.cget("sashwidth")))
        low, high = 0, max(0, width - sash)
        mode = self.layout_mode.get()
        if mode == "source":
            target = high
        elif mode == "blocks":
            target = low
        else:
            target = max(low, min(high, round(width * self.source_width_fraction)))
        self.workspace.paneconfig(self.source_pane, minsize=1)
        self.workspace.paneconfig(self.blocks_pane, minsize=1)
        self.workspace.sash_place(0, target, 0)

    def _hide_source_pane(self):
        self.layout_mode.set("blocks")
        self._place_layout_sash()

    def _hide_blocks_pane(self):
        self.layout_mode.set("source")
        self._place_layout_sash()

    def _restore_split(self):
        self.layout_mode.set("split")
        self._place_layout_sash()

    def _update_split_fraction(self, event=None):
        if self.layout_mode.get() != "split":
            return
        width = self.workspace.winfo_width()
        if width > 1:
            pos = self.workspace.sash_coord(0)[0]
            self.source_width_fraction = max(0.28, min(0.76, pos / width))

    # ─────────────────────── edits via Text widgets ───────────────────────

    def _on_source_key(self, event):
        if event.keysym in ("Shift_L", "Shift_R", "Control_L", "Control_R", "Alt_L", "Alt_R"):
            return "break"
        self.before_states[self.source_text] = {
            "value": self.source_text.get("1.0", "end-1c"),
            "start": self.source_text.index("insert"),
            "end": self.source_text.index("insert"),
        }

    def _on_source_modified(self, event=None):
        if self._updating:
            return
        if not self.source_text.edit_modified():
            return
        self.source_text.edit_modified(False)
        new_value = self.source_text.get("1.0", "end-1c")
        delta = derive_delta(
            self.before_states.pop(self.source_text, None),
            self.known_values.get(self.source_text, ""),
            new_value,
        )
        self.known_values[self.source_text] = new_value
        self._apply_edit(delta["start"], delta["end"], delta["inserted"], self.source_text)

    def _process_block_input(self, area: tk.Text, block_id: str):
        if not area.winfo_exists():
            return
        if hasattr(self.backend, "pump") and self.backend.pump.depth:
            try:
                while self.backend.pump.depth:
                    self.backend.pump.drain()
            except Exception:
                pass
        self._sync_blocks()
        block = next((b for b in self.blocks if b["id"] == block_id), None)
        if not block:
            return
        text = area.get("1.0", "end-1c")
        delta = derive_delta(
            self.before_states.pop(area, None),
            self.known_values.get(area, ""),
            text,
        )
        self.known_values[area] = text
        offset = block["body_start"]
        self._apply_edit(offset + delta["start"], offset + delta["end"], delta["inserted"], area)

    def _apply_edit(self, start: int, end: int, inserted: str, origin: Optional[tk.Text]):
        try:
            res = self.backend.apply_edit({"start": start, "end": end, "inserted": inserted})
        except Exception:
            return
        self.stats_patches += 1

        self._schedule_projections()
        self._schedule_status()
        self._schedule_save()

    def _set_text_without_scroll(self, widget: tk.Text, text: str):
        yview = widget.yview()
        widget.edit_modified(False)
        widget.unbind("<<Modified>>")
        widget.delete("1.0", "end")
        widget.insert("1.0", text)
        widget.yview_moveto(yview[0])
        widget.edit_modified(False)
        if widget is self.source_text:
            widget.bind("<<Modified>>", self._on_source_modified)
        else:
            for view in self.block_views.values():
                if view.get("area") is widget and "modified_cb" in view:
                    widget.bind("<<Modified>>", view["modified_cb"])
                    break

    # ─────────────────────── projections ──────────────────────────────────

    def _schedule_projections(self, delay: int = 0) -> None:
        if self.proj_after:
            self.root.after_cancel(self.proj_after)
            self.proj_after = None
        self.proj_after = self.root.after(delay, self._flush_projections)

    def _flush_projections(self):
        self.proj_after = None
        if hasattr(self.backend, "pump") and self.backend.pump.depth:
            try:
                while self.backend.pump.depth:
                    self.backend.pump.drain()
            except Exception:
                pass
        text = self.backend.text()
        current = self.source_text.get("1.0", "end-1c")
        if current != text and self.root.focus_get() is not self.source_text:
            self._set_text_without_scroll(self.source_text, text)
            self.known_values[self.source_text] = text

        self._sync_blocks()

        current_ids = [b["id"] for b in self.blocks]
        if current_ids != self._prev_block_ids:
            self._render_blocks()
            return

        for block in self.blocks:
            view = self.block_views.get(block["id"])
            if not view:
                continue
            area: tk.Text = view["area"]
            if self.root.focus_get() is area:
                continue
            body = text[block["body_start"] : block["body_end"]]
            if area.get("1.0", "end-1c") != body:
                self._set_text_without_scroll(area, body)
                self.known_values[area] = body
            view["title"].config(text=block.get("name", "Unnamed block") or "Unnamed block")
            view["range"].config(text=f'{block.get("body_start", 0)}:{block.get("body_end", 0)}')

    # ─────────────────────── block rendering ──────────────────────────────

    def _render_blocks(self):
        for child in list(self.blocks_inner.children.values()):
            if child is not self.empty_label:
                child.destroy()
        self.block_views.clear()

        if not self.blocks:
            self.empty_label.place(relx=0.5, rely=0.5, anchor="center")
            self.empty_label.lift()
            return
        self.empty_label.place_forget()

        for idx, block in enumerate(self.blocks):
            row = tk.Frame(self.blocks_inner, bg="#f4f2eb")
            row.pack(fill="x", pady=(0, 1))

            heading = tk.Frame(row, height=43, bg="#f4f2eb")
            heading.pack(fill="x")
            heading.pack_propagate(False)

            tk.Label(heading, text=str(idx + 1).zfill(2), font=("ui-monospace", 9, "bold"), fg="#ff5b35", bg="#f4f2eb").pack(side="left", padx=(4, 0))
            title = tk.Label(heading, text=block.get("name", "Unnamed"), font=("ui-monospace", 10, "bold"), anchor="w", bg="#f4f2eb")
            title.pack(side="left", fill="x", expand=True, padx=8)
            range_lbl = tk.Label(heading, text=f'{block.get("body_start", 0)}:{block.get("body_end", 0)}', font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)

            area = tk.Text(row, wrap="none", height=8, font=("SFMono-Regular", 12), bg="#f4f2eb", fg="#171713", insertbackground="#ff5b35", padx=20, pady=12)
            area.pack(fill="both", expand=True)
            body = self.backend.text()[block.get("body_start", 0) : block.get("body_end", 0)]
            area.insert("1.0", body)
            self.known_values[area] = body

            def _block_modified(event, blk=block, a=area):
                self._on_block_modified(blk, a)

            area.bind("<<Modified>>", _block_modified)
            area.bind("<Key>", lambda e, blk=block, a=area: self._on_block_key(blk, a), add="+")
            area.bind("<Button-1>", lambda e: self._schedule_cursor(), add="+")
            area.bind("<Motion>", lambda e: self._schedule_cursor(), add="+")

            self.block_views[block["id"]] = {
                "row": row,
                "heading": heading,
                "number": None,
                "title": title,
                "range": range_lbl,
                "area": area,
                "modified_cb": _block_modified,
            }
        self._prev_block_ids = [b["id"] for b in self.blocks]

    def _on_block_key(self, block, area: tk.Text):
        if not area.winfo_exists():
            return
        self.before_states[area] = {
            "value": area.get("1.0", "end-1c"),
            "start": area.index("insert"),
            "end": area.index("insert"),
        }

    def _on_block_modified(self, block, area: tk.Text):
        if self._updating:
            return
        if not area.edit_modified():
            return
        area.edit_modified(False)
        self._process_block_input(area, block["id"])

    def _refresh_blocks_from_backend(self):
        self._sync_blocks()
        self._render_blocks()

    # ─────────────────────── cursors, status, save ────────────────────────

    def _schedule_status(self, delay: int = 0):
        if self.status_after:
            self.root.after_cancel(self.status_after)
            self.status_after = None
        self.status_after = self.root.after(delay, self._flush_status)

    def _flush_status(self):
        self.status_after = None
        text = self.backend.text()
        self.doc_var.set(f"{len(text)} chars")
        try:
            blks = self.backend.scan()
            self.block_var.set(f"{len(blks)} blocks")
        except Exception:
            pass
        self.patch_var.set(f"{self.stats_patches} patches")

    def _schedule_cursor(self, delay: int = 0):
        foc = self.root.focus_get()
        if isinstance(foc, tk.Text):
            try:
                self.cursor_var.set(f"cursor {foc.index('insert')}")
            except Exception:
                pass

    def _schedule_save(self):
        if self.save_after:
            self.root.after_cancel(self.save_after)
            self.save_after = None
        self.save_var.set("modified")
        self.save_after = self.root.after(1200, self._save_now)

    def _save_now(self, event=None):
        if hasattr(self, "save_var") and self.save_var:
            self.save_var.set("saved local")

    # ─────────────────────── doc mutations ────────────────────────────────

    def _reset_document(self):
        self.backend.reset(SAMPLE)
        self.stats_patches = 0
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self.before_states.pop(self.source_text, None)
        self._refresh_blocks_from_backend()
        self._schedule_status()
        self._schedule_save()

    def _append_block(self):
        sep = (
            ""
            if not self.backend.text()
            else "\n" if self.backend.text().endswith("\n") else "\n\n"
        )
        addition = f"{sep}```\n\n```"
        self.backend.apply_edit(
            {"start": len(self.backend.text()), "end": len(self.backend.text()), "inserted": addition}
        )
        self.stats_patches += 1
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self._refresh_blocks_from_backend()
        self._schedule_status()
        self._schedule_save()

    # ─────────────────────── benchmark panel ──────────────────────────────

    def _run_bench_streaming(self):
        scenario = self.bench_scenario_var.get()
        tokens = max(100, int(self.bench_tokens_var.get() or "4000"))
        mode = self.bench_mode_var.get()
        batch = max(1, int(self.bench_batch_var.get() or "4"))
        workload = scenario if scenario in ("stream", "paste") else "stream"
        self.bench_status_var.set("running…")
        self.root.update_idletasks()

        if mode == "backend":
            import sys
            from pathlib import Path
            sys.path.insert(0, str(Path(__file__).resolve().parent))
            from bench.run import build_tokens, run_scenario_on_backend, format_backend_result, pump_backpressure_report, format_backpressure

            lines: list[str] = []
            lines.append(f"=== Backend benchmark: {scenario} ({tokens} tokens) ===\n")
            tokens_list = build_tokens(tokens)
            piece_res = run_scenario_on_backend("piece", scenario, tokens_list)
            slot_res = run_scenario_on_backend("slot", scenario, tokens_list)
            lines.append(format_backend_result(piece_res))
            lines.append("")
            lines.append(format_backend_result(slot_res))
            faster = piece_res["backend"] if piece_res["wall_ms"] < slot_res["wall_ms"] else slot_res["backend"]
            ratio = max(piece_res["wall_ms"], slot_res["wall_ms"]) / max(1e-6, min(piece_res["wall_ms"], slot_res["wall_ms"]))
            lines.append(f"==> faster wall : {faster} ({ratio:.2f}x)")
            if scenario == "firehose":
                bp = pump_backpressure_report(tokens)
                lines.append(format_backpressure(bp))
            self.bench_status_var.set("done")
            self._show_bench_output("\n".join(lines))
            return

        lines = [f'Running system "{workload}" on both backends through the real frontend...\n']
        self._bench_lines = lines
        self._bench_workload = workload
        self._bench_tokens = tokens
        self._bench_batch = batch
        self._bench_kind_idx = 0
        self._bench_kinds = ["piece", "slot"]
        self._bench_results = []
        self._bench_saved_kind = self.backend_kind.get()
        self._bench_saved_text = self.source_text.get("1.0", "end-1c")
        self._bench_stream_next()

    def _bench_stream_next(self):
        if self._bench_kind_idx >= len(self._bench_kinds):
            self._bench_finish()
            return
        kind = self._bench_kinds[self._bench_kind_idx]
        self._bench_kind_idx += 1
        self.bench_status_var.set(f"bench: {kind}…")
        if self._bench_workload == "paste":
            self._bench_paste(kind)
        else:
            self._bench_stream(kind)

    def _bench_finish(self):
        self._bench_restore_state()
        if len(self._bench_results) == 2:
            a, b = self._bench_results[0], self._bench_results[1]
            if self._bench_workload == "paste":
                key = "timeToCards"
                faster = a if a[key] <= b[key] else b
                ratio = max(a[key], b[key]) / max(1e-6, min(a[key], b[key]))
                self._bench_lines.append(f"\n==> faster time to cards : {faster['name']}  ({ratio:.2f}x)\n")
            else:
                faster_wall = a if a["wall"] <= b["wall"] else b
                wall_ratio = max(a["wall"], b["wall"]) / max(1e-6, min(a["wall"], b["wall"]))
                self._bench_lines.append(f"\n==> faster total wall : {faster_wall['name']}  ({wall_ratio:.2f}x)\n")
                faster_max = a if a["maxFrame"] <= b["maxFrame"] else b
                max_ratio = max(a["maxFrame"], b["maxFrame"]) / max(1e-6, min(a["maxFrame"], b["maxFrame"]))
                self._bench_lines.append(f"==> faster worst frame : {faster_max['name']}  ({max_ratio:.2f}x)\n")
        self.bench_status_var.set("done")
        self._show_bench_output("".join(self._bench_lines))

    def _bench_restore_state(self):
        self.backend_kind.set(self._bench_saved_kind)
        self.backend = BACKENDS[self._bench_saved_kind]()
        self.backend.reset(self._bench_saved_text)
        self._sync_label_var()
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self._sync_blocks()
        self._render_blocks()

    def _bench_stream(self, kind):
        self.backend_kind.set(kind)
        self.backend = BACKENDS[kind]()
        self.backend.reset(SAMPLE)
        self._sync_label_var()
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self._sync_blocks()
        self._render_blocks()
        self.root.update_idletasks()

        tokens = buildTokens(self._bench_tokens)
        frame_times = []
        delivered = [0]
        start_len = len(self.backend.text())
        t0 = time.perf_counter()
        per_token = self._bench_batch
        skipped_stale = [0]

        def tick():
            if delivered[0] >= len(tokens):
                wall = (time.perf_counter() - t0) * 1000
                frame_times.sort()
                p95_idx = min(len(frame_times) - 1, int(0.95 * len(frame_times))) if frame_times else 0
                janky = sum(1 for f in frame_times if f > 16.7)
                grew = len(self.backend.text()) - start_len
                lost = self._bench_tokens - grew
                cards = len(self.block_views)
                result = {
                    "name": self.backend.name,
                    "wall": wall,
                    "tokens": len(tokens),
                    "perToken": per_token,
                    "frames": len(frame_times),
                    "charsPerSec": (self._bench_tokens / wall) * 1000 if wall > 0 else 0,
                    "medFrame": frame_times[len(frame_times) // 2] if frame_times else 0,
                    "p95Frame": frame_times[p95_idx] if frame_times else 0,
                    "maxFrame": max(frame_times) if frame_times else 0,
                    "jankyFrames": janky,
                    "offered": self._bench_tokens,
                    "grew": grew,
                    "lost": lost,
                    "skippedStale": skipped_stale[0],
                    "blocks": len(self.blocks),
                    "cards": cards,
                    "finalLen": len(self.backend.text()),
                }
                self._bench_results.append(result)
                self._bench_format_stream(result)
                self._bench_restore_state()
                self.root.after(100, self._bench_stream_next)
                return

            f_start = time.perf_counter()
            chunk = tokens[delivered[0]:delivered[0] + per_token]
            delivered[0] += per_token

            self._sync_blocks()
            if not self.blocks:
                skipped_stale[0] += len(chunk)
                self.root.update()
                frame_times.append((time.perf_counter() - f_start) * 1000)
                self.root.after(0, tick)
                return

            block_id = self.blocks[0]["id"]
            view = self.block_views.get(block_id)
            if not view or not view.get("area"):
                skipped_stale[0] += len(chunk)
                self.root.update()
                frame_times.append((time.perf_counter() - f_start) * 1000)
                self.root.after(0, tick)
                return

            area = view["area"]
            self.before_states[area] = {
                "value": area.get("1.0", "end-1c"),
                "start": area.index("insert"),
                "end": area.index("insert"),
            }
            area.config(state="normal")
            area.insert("end", chunk)
            area.see("end")
            self._process_block_input(area, block_id)
            if area.winfo_exists():
                self.known_values[area] = area.get("1.0", "end-1c")
            self.root.update()

            dt = (time.perf_counter() - f_start) * 1000
            frame_times.append(dt)
            self.root.after(0, tick)

        tick()

    def _bench_paste(self, kind):
        self.backend_kind.set(kind)
        self.backend = BACKENDS[kind]()
        self.backend.reset("")
        self._sync_label_var()
        self._set_text_without_scroll(self.source_text, "")
        self.known_values[self.source_text] = ""
        self._sync_blocks()
        self._render_blocks()
        self.root.update_idletasks()

        code_line = "const value = compute(items.map((x) => x.id)).reduce((a, b) => a + b, 0);\n"
        block_count = self._bench_batch
        approx_chars = self._bench_tokens
        per_block = max(1, approx_chars // max(1, block_count) // len(code_line))
        parts = []
        for b in range(block_count):
            parts.append(f"Section {b + 1} - generated module")
            parts.append("```")
            parts.append(f"// language: js - block {b + 1}")
            for i in range(per_block):
                line = code_line.replace("value", f"v{b}_{i}")
                parts.append(line.rstrip("\n"))
            parts.append("```")
            parts.append("")
        doc = "\n".join(parts)

        self._set_text_without_scroll(self.source_text, doc)
        self.known_values[self.source_text] = doc

        t0 = time.perf_counter()
        self.backend.reset(doc)
        self._sync_blocks()
        self._render_blocks()
        if hasattr(self.backend, "_schedule_scan"):
            self.backend._schedule_scan(0)
        self.root.update_idletasks()

        poll_count = [0]

        def poll():
            poll_count[0] += 1
            if poll_count[0] > 600:
                wall = (time.perf_counter() - t0) * 1000
                result = {
                    "name": self.backend.name,
                    "wall": wall,
                    "timeToCards": wall,
                    "docLen": len(doc),
                    "blockCount": block_count,
                    "blocks": len(self.blocks),
                    "cards": len(self.block_views),
                    "finalLen": len(self.backend.text()),
                }
                self._bench_results.append(result)
                self._bench_format_paste(result)
                self._bench_restore_state()
                self.root.after(100, self._bench_stream_next)
                return

            if len(self.block_views) >= block_count and self.source_text.get("1.0", "end-1c") == self.backend.text():
                wall = (time.perf_counter() - t0) * 1000
                result = {
                    "name": self.backend.name,
                    "wall": wall,
                    "timeToCards": wall,
                    "docLen": len(doc),
                    "blockCount": block_count,
                    "blocks": len(self.blocks),
                    "cards": len(self.block_views),
                    "finalLen": len(self.backend.text()),
                }
                self._bench_results.append(result)
                self._bench_format_paste(result)
                self._bench_restore_state()
                self.root.after(100, self._bench_stream_next)
                return

            self.root.after(10, poll)

        poll()

    def _bench_format_stream(self, r):
        self._bench_lines.append(
            f"\n[{r['name']}]\n"
            f"  total wall  : {r['wall']:.1f} ms\n"
            f"  throughput  : {r['charsPerSec']:.0f} chars/s\n"
            f"  frames      : {r['frames']} ({r['perToken']} chars/token)\n"
            f"  med frame   : {r['medFrame']:.2f} ms\n"
            f"  p95 frame   : {r['p95Frame']:.2f} ms\n"
            f"  max frame   : {r['maxFrame']:.2f} ms\n"
            f"  janky >16.7 : {r['jankyFrames']}\n"
            f"  offered/kept: {r['offered']}/{r['grew']}\n"
            f"  lost chars  : {r['lost']} (stale-skip {r['skippedStale']})\n"
            f"  blocks/cards: {r['blocks']}/{r['cards']}\n"
            f"  finalLen    : {r['finalLen']}\n"
        )

    def _bench_format_paste(self, r):
        self._bench_lines.append(
            f"\n[{r['name']}]\n"
            f"  time to cards: {r['timeToCards']:.1f} ms\n"
            f"  total wall   : {r['wall']:.1f} ms\n"
            f"  doc length   : {r['docLen']:,} chars\n"
            f"  applied len  : {r['finalLen']:,}\n"
            f"  blocks/cards : {r['blocks']}/{r['cards']} (expected {r['blockCount']})\n"
        )


    def _run_stress_visual(self):
        """Run the 3-phase visual Stress Test through the real GUI pipeline."""
        import platform
        # Check if running in headless mode
        if platform.system() == "Linux" and not os.environ.get("DISPLAY"):
            from bench.run_stress import run_stress_test, format_stress_result
            scale = max(1, min(5, int(self.stress_scale_var.get() or "2")))
            lines = [f"Headless mode - running CLI stress test\n", f"scale={scale}\n\n"]
            for kind in ("piece", "slot"):
                m = run_stress_test(kind, lambda k: BACKENDS[k](), scale)
                lines.append(format_stress_result(m))
            self._show_bench_output("".join(lines))
            return

        scale = max(1, min(5, int(self.stress_scale_var.get() or "2")))
        self.bench_status_var.set("stress: starting...")
        self._runner = StressGuiRunner(self, scale, lambda k: PieceBackend() if k == "piece" else SlotBackend())
        self._runner.start()

    def _show_bench_output(self, text: str):
        """Display benchmark results in a scrollable popup window."""
        popup = tk.Toplevel(self.root)
        popup.title("Benchmark Results")
        popup.geometry("700x500")
        popup.configure(bg="#171713")

        out = tk.Text(
            popup,
            wrap="none",
            font=("SFMono-Regular", 11),
            bg="#171713",
            fg="#f4f2eb",
            insertbackground="#ff5b35",
            padx=16,
            pady=12,
        )
        out.insert("1.0", text)
        out.configure(state="disabled")
        out.pack(fill="both", expand=True)

        btn_frame = tk.Frame(popup, bg="#171713")
        btn_frame.pack(fill="x", pady=(0, 8))
        tk.Button(
            btn_frame,
            text="Close",
            command=popup.destroy,
            bg="#333",
            fg="#f4f2eb",
            relief="flat",
            padx=16,
            font=("ui-monospace", 9),
        ).pack(side="right", padx=16)


def main():
    random.seed(0)
    root = tk.Tk()
    app = SingleTextApp(root)
    root.update()
    root.mainloop()


if __name__ == "__main__":
    main()
