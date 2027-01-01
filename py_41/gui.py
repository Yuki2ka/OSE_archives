#!/usr/bin/env python3
"""
SingleText.py – 3-panel ChatML GUI with toggle panels and improved benchmark (BOTH)
Best version, no backward-compat needed but keeps js-py-rust similar.

Features:
  * ChatML via src.chatml_parser
  * 3 panels: TEXT (source), MESSAGES, BLOCKS – toggles with color state, no SPLIT
  * PanedWindow with size-neutral sash placement (original had no resize bug)
  * Sync fix: title/lang name updates after editing message (```lang)
  * Improved visual RUN SYSTEM BENCHMARK (BOTH)
"""

from __future__ import annotations
import base64
import hashlib
import io
import os
from pathlib import Path
import subprocess
import sys
import time
from threading import Thread
from typing import Any, Dict, List, Optional
import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk

try:
    from PIL import Image, ImageTk
except ImportError:  # Tk's native PNG/GIF support remains as a fallback.
    Image = None
    ImageTk = None

from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.file_system_registry import FileSystemRegistry
from src.originals_store import OriginalsStore
from src.projection_manager import BlockNotFoundError, ProjectionManager
from src.projections import Base64Projection, ProjectionError, ProjectionMergeConflict, ProjectionType
from src.telemetry import configure_console_logging, log_event
from src.chatml_parser import parse as chatml_parse, START, END
from src.clipboard import preserve_windows_unicode_clipboard, text_from_tk_clipboard
from bench.stress_gui_runner import StressGuiRunner

def im_start(role: str) -> str:
    return f"{START}{role}"

SAMPLE = f"""{im_start('system')}
You are a concise assistant.

Policy
```text
Answer directly and safely.
```
{END}
{im_start('user')}
Explain how this editor works.

Example
```js
console.log("One source; two editable projections.");
```
{END}
"""

BACKENDS = {"piece": lambda: PieceBackend(), "slot": lambda: SlotBackend()}

def fallback_diff(old: str, new: str) -> Dict[str, Any]:
    s = 0
    m = min(len(old), len(new))
    while s < m and old[s] == new[s]:
        s += 1
    oe, ne = len(old), len(new)
    while oe > s and ne > s and old[oe-1] == new[ne-1]:
        oe -= 1; ne -= 1
    return {"start": s, "end": oe, "inserted": new[s:ne]}

def derive_delta(before: Optional[Dict[str, Any]], known: str, current: str) -> Dict[str, Any]:
    if not before:
        return fallback_diff(known, current)
    return fallback_diff(before["value"], current)

def percentile(values: List[float], p: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered)-1, int(len(ordered)*p))
    return ordered[idx]

def build_bench_message(index: int, lines: int = 2) -> str:
    body = "\n".join([f"line {index}:{n} — parser payload" for n in range(lines)])
    role = "user" if index % 2 else "system"
    return f"{im_start(role)}\nmessage {index}\n```js\n{body}\n```\n{END}\n"

def build_bench_document(count: int, lines: int = 2) -> str:
    return "".join([build_bench_message(i, lines) for i in range(count)])

def block_fence_label(block: Dict[str, Any]) -> str:
    title = str(block.get("title", "")).strip()
    return f"```{title}" if title and title != "plain text" else "```"

def block_card_label(block: Dict[str, Any]) -> str:
    name = block.get("name") if not block.get("unnamed") else None
    if not name:
        name = block.get("name") or "Unnamed block"
    return f"{name}  {block_fence_label(block)}"

class SingleTextApp:
    def __init__(self, root: tk.Tk):
        self.root = root
        root.title("SingleText / ChatML – swappable sync")
        root.minsize(1100, 700)
        root.configure(bg="#f4f2eb")
        configure_console_logging()
        self._copied_text: str | None = None
        root.protocol("WM_DELETE_WINDOW", self._on_close)

        self.working_root = Path(__file__).resolve().parent.parent
        self.backend_kind = tk.StringVar(value="piece")
        self.backend = BACKENDS["piece"]()
        self.backend.reset(SAMPLE)
        self.projections = self._new_projection_manager()
        self.tree = chatml_parse(SAMPLE)
        self.before_states: Dict[Any, Dict[str, Any]] = {}
        self.known_values: Dict[Any, str] = {}
        self.stats_patches = 0
        self.proj_after: Optional[str] = None
        self.status_after: Optional[str] = None
        self.save_after: Optional[str] = None
        self._updating = False

        self.visible_panels = set(["source","messages","blocks"])
        self.panel_buttons: Dict[str, tk.Button] = {}
        self.panes: Dict[str, tk.Frame] = {}
        self.block_views: Dict[str, Dict[str, Any]] = {}
        self.message_views: Dict[str, Dict[str, Any]] = {}
        self.image_views: Dict[str, Dict[str, Any]] = {}
        self.inline_image_originals = OriginalsStore(self._inline_image_cache_path())
        self.inline_image_modes: Dict[str, str] = {}
        self._remote_image_fetches: set[str] = set()
        self._remote_image_errors: Dict[str, str] = {}
        self._prev_block_ids: List[str] = []
        self._prev_message_ids: List[str] = []
        self._prev_image_ids: List[str] = []
        self._last_fracs = {"source": 0.38, "messages": 0.32}

        self._build_topbar()
        self._build_bench_bar()
        self._build_workspace()
        self._build_statusbar()
        self._bind_keys()
        self._reset_document()
        self._apply_panel_layout()
        self._schedule_status()

    # ── UI ──
    def _build_topbar(self):
        top = tk.Frame(self.root, height=66, bg="#fffdf7", highlightbackground="#171713", highlightthickness=1)
        top.pack(fill="x"); top.pack_propagate(False)
        brand = tk.Frame(top, bg="#fffdf7")
        brand.pack(side="left", fill="y")
        tk.Label(brand, text="SingleText / ChatML", font=("Inter", 14, "bold"), bg="#fffdf7").pack(anchor="w", padx=20, pady=(10,0))
        self.backend_name_var = tk.StringVar(value=self.backend.name)
        tk.Label(brand, textvariable=self.backend_name_var, font=("ui-monospace", 8), fg="#77776d", bg="#fffdf7").pack(anchor="w", padx=20)

        actions = tk.Frame(top, bg="#fffdf7")
        actions.pack(side="right", fill="y", padx=8)

        bf = tk.Frame(actions, bg="#fffdf7"); bf.pack(side="left", padx=12)
        tk.Label(bf, text="SYNC BACKEND", font=("ui-monospace", 7, "bold"), fg="#77776d", bg="#fffdf7").pack(anchor="w")
        sw = tk.Frame(bf, bg="#fffdf7"); sw.pack()
        self._backend_buttons = []
        for kind,label in [("piece","PieceTable"),("slot","SyncPump")]:
            b = tk.Button(sw, text=label, width=12, font=("ui-monospace", 8, "bold"), relief="flat", bg="#ece9de", fg="#171713", command=lambda k=kind: self._switch_backend(k))
            b.pack(side="left", padx=1)
            if kind == self.backend_kind.get():
                b.configure(bg="#171713", fg="white")
            b._kind = kind
            self._backend_buttons.append(b)

        pf = tk.Frame(actions, bg="#fffdf7"); pf.pack(side="left", padx=12)
        tk.Label(pf, text="PANELS", font=("ui-monospace", 7, "bold"), fg="#77776d", bg="#fffdf7").pack(anchor="w")
        toggles = tk.Frame(pf, bg="#fffdf7"); toggles.pack()
        for panel,label,abg,afg in [("source","TEXT","#171713","white"),("messages","MESSAGES","#ff5b35","white"),("blocks","BLOCKS","#d9f44a","#171713")]:
            btn = tk.Button(toggles, text=label, width=10, font=("ui-monospace", 8, "bold"), relief="flat", bg=abg, fg=afg, command=lambda p=panel: self._toggle_panel(p))
            btn.pack(side="left", padx=1)
            btn._panel = panel; btn._active_bg = abg; btn._active_fg = afg; btn._inactive_bg = "#ece9de"
            self.panel_buttons[panel] = btn

        tk.Button(actions, text="SET FOLDER", font=("ui-monospace", 8, "bold"), width=10, bg="#fffdf7", relief="flat", command=self._set_project_root).pack(side="left", padx=4)
        tk.Button(actions, text="FOLDER", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self._open_project_root).pack(side="left", padx=4)
        tk.Button(actions, text="SAVE ALL", font=("ui-monospace", 8, "bold"), width=9, bg="#d9f44a", relief="flat", command=self._save_all_blocks).pack(side="left", padx=4)
        tk.Button(actions, text="FILES", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self._check_file_changes).pack(side="left", padx=4)
        tk.Button(actions, text="BENCH", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self._toggle_bench_panel).pack(side="left", padx=4)
        tk.Button(actions, text="RESET", font=("ui-monospace", 8, "bold"), width=8, bg="#d9f44a", relief="flat", command=self._reset_document).pack(side="left", padx=4)

    def _build_bench_bar(self):
        bar = tk.Frame(self.root, bg="#f4f2eb", height=38); bar.pack(fill="x"); bar.pack_propagate(False)
        tk.Label(bar, text="BENCH", font=("ui-monospace", 8, "bold"), fg="#77776d", bg="#f4f2eb").pack(side="left", padx=(16,8))
        tk.Label(bar, text="Workload", font=("ui-monospace", 8), bg="#f4f2eb").pack(side="left")
        self.bench_case_var = tk.StringVar(value="stream")
        ttk.Combobox(bar, textvariable=self.bench_case_var, values=["stream","mount","structural"], width=18, font=("ui-monospace",9)).pack(side="left", padx=4)
        tk.Label(bar, text="Size", font=("ui-monospace", 8), bg="#f4f2eb").pack(side="left", padx=(12,2))
        self.bench_size_var = tk.StringVar(value="40")
        tk.Entry(bar, textvariable=self.bench_size_var, width=6, font=("ui-monospace",9)).pack(side="left", padx=2)
        tk.Label(bar, text="Batch", font=("ui-monospace", 8), bg="#f4f2eb").pack(side="left", padx=(12,2))
        self.bench_batch_var = tk.StringVar(value="20")
        tk.Entry(bar, textvariable=self.bench_batch_var, width=6, font=("ui-monospace",9)).pack(side="left", padx=2)
        tk.Label(bar, text="Scale", font=("ui-monospace", 8), bg="#f4f2eb").pack(side="left", padx=(12,2))
        self.stress_scale_var = tk.StringVar(value="2")
        tk.Spinbox(bar, from_=1, to=5, textvariable=self.stress_scale_var, width=3, font=("ui-monospace",9)).pack(side="left", padx=2)
        self.bench_status_var = tk.StringVar(value="bench idle")
        tk.Label(bar, textvariable=self.bench_status_var, font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb").pack(side="left", padx=12)
        tk.Button(bar, text="▶ Stress Test", bg="#ff5b35", fg="white", font=("ui-monospace",9,"bold"), relief="flat", command=self._run_stress_visual).pack(side="right", padx=4)
        tk.Button(bar, text="▶ RUN SYSTEM BENCHMARK (BOTH)", bg="#171713", fg="white", font=("ui-monospace",9,"bold"), relief="flat", padx=16, command=self._run_bench_both).pack(side="right", padx=16)

    def _build_workspace(self):
        # PanedWindow with size-neutral sash placement – fixes window width change bug
        self.workspace = tk.PanedWindow(self.root, orient="horizontal", sashwidth=7, bg="#d9f44a", showhandle=False)
        self.workspace.pack(fill="both", expand=True)

        for key, title in [("source","01  Editable ChatML"),("messages","02  Editable messages"),("blocks","03  Editable blocks")]:
            pane = tk.Frame(self.workspace, bg="#fffdf7" if key=="source" else "#f4f2eb", highlightbackground="#171713", highlightthickness=1)
            self.panes[key] = pane
            tk.Label(pane, text=title, font=("ui-monospace", 9, "bold"), anchor="w", bg="#fffdf7" if key=="source" else "#f4f2eb").pack(fill="x", padx=12, pady=(6,0))
            var_name = f"{key}_info_var" if key!="source" else "source_info_var"
            # Actually source_info_var, message_info_var, block_info_var
            if key=="source":
                self.source_info_var = tk.StringVar(value="0 chars")
                tk.Label(pane, textvariable=self.source_info_var, font=("ui-monospace",8), fg="#77776d", bg="#fffdf7", anchor="w").pack(fill="x", padx=12)
                self.source_text = tk.Text(pane, wrap="none", font=("SFMono-Regular",12), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8, undo=True)
                self.source_text.pack(fill="both", expand=True, padx=1, pady=1)
                self.known_values[self.source_text] = ""
                self.source_text.bind("<<Modified>>", self._on_source_modified)
                self.source_text.bind("<Key>", self._on_source_key, add="+")
            elif key=="messages":
                self.message_info_var = tk.StringVar(value="0 items")
                tk.Label(pane, textvariable=self.message_info_var, font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)
                self.messages_canvas = tk.Canvas(pane, bg="#f4f2eb", highlightthickness=0)
                self.messages_inner = tk.Frame(self.messages_canvas, bg="#f4f2eb")
                self.messages_inner.bind("<Configure>", lambda e: self.messages_canvas.configure(scrollregion=self.messages_canvas.bbox("all")))
                self.messages_canvas.create_window((0,0), window=self.messages_inner, anchor="nw")
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.messages_canvas.yview)
                self.messages_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.messages_canvas.pack(fill="both", expand=True)
            else:
                self.block_info_var = tk.StringVar(value="0 items")
                tk.Label(pane, textvariable=self.block_info_var, font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)
                self.blocks_canvas = tk.Canvas(pane, bg="#f4f2eb", highlightthickness=0)
                self.blocks_inner = tk.Frame(self.blocks_canvas, bg="#f4f2eb")
                self.blocks_inner.bind("<Configure>", lambda e: self.blocks_canvas.configure(scrollregion=self.blocks_canvas.bbox("all")))
                self.blocks_canvas.create_window((0,0), window=self.blocks_inner, anchor="nw")
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.blocks_canvas.yview)
                self.blocks_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.blocks_canvas.pack(fill="both", expand=True)

        for k in ["source","messages","blocks"]:
            self.workspace.add(self.panes[k], minsize=1, width=300)
        self.root.after_idle(self._place_panes_sash)
        self.workspace.bind("<ButtonRelease-1>", self._on_sash_release)

    def _on_sash_release(self, event=None):
        try:
            w = self.workspace.winfo_width()
            if w <= 1: return
            panes = list(self.workspace.panes())
            if len(panes) >= 2:
                try:
                    pos0 = self.workspace.sash_coord(0)[0]
                    self._last_fracs["source"] = max(0.15, min(0.7, pos0 / max(1,w)))
                except Exception:
                    pass
            if len(panes) == 3:
                try:
                    pos1 = self.workspace.sash_coord(1)[0]
                    self._last_fracs["messages"] = max(0.15, min(0.7, (pos1 - w*self._last_fracs["source"]) / max(1,w)))
                except Exception:
                    pass
        except Exception:
            pass

    def _place_panes_sash(self):
        try:
            w = self.workspace.winfo_width()
            if w <= 1:
                self.root.after(50, self._place_panes_sash)
                return
            sash_w = max(1, int(self.workspace.cget("sashwidth")))
            low, high = 0, max(0, w - sash_w)
            n = len(list(self.workspace.panes()))
            if n == 2:
                frac = self._last_fracs.get("source", 0.4)
                target = max(low, min(high, int(w*frac)))
                self.workspace.sash_place(0, target, 0)
            elif n == 3:
                f0 = self._last_fracs.get("source", 0.38)
                f1 = self._last_fracs.get("messages", 0.32)
                t0 = max(low, min(high, int(w*f0)))
                rem = max(0, w - t0 - sash_w)
                t1 = t0 + sash_w + max(low, min(rem, int(rem * (f1/(1-f0)) if (1-f0)>0 else 0.5)))
                t1 = max(low, min(high, t1))
                if t1 <= t0:
                    t1 = min(high, t0+100)
                self.workspace.sash_place(0, t0, 0)
                try:
                    self.workspace.sash_place(1, t1, 0)
                except Exception:
                    pass
        except Exception:
            pass

    def _build_statusbar(self):
        self.statusbar = tk.Frame(self.root, height=28, bg="#171713")
        self.statusbar.pack(fill="x", side="bottom"); self.statusbar.pack_propagate(False)
        self.doc_var = tk.StringVar(value="0 chars")
        self.block_var = tk.StringVar(value="0 blocks")
        self.message_var = tk.StringVar(value="0 messages")
        self.patch_var = tk.StringVar(value="0 patches")
        self.cursor_var = tk.StringVar(value="cursor 0")
        self.save_var = tk.StringVar(value="local")
        for _,var in [("DOC",self.doc_var),("MSGS",self.message_var),("BLOCKS",self.block_var),("PATCHES",self.patch_var)]:
            tk.Label(self.statusbar, textvariable=var, font=("ui-monospace",8), fg="#f4f2eb", bg="#171713").pack(side="left", padx=12)
        tk.Label(self.statusbar, textvariable=self.cursor_var, font=("ui-monospace",8), fg="#f4f2eb", bg="#171713").pack(side="right", padx=12)
        tk.Label(self.statusbar, textvariable=self.save_var, font=("ui-monospace",8), fg="#f4f2eb", bg="#171713").pack(side="right", padx=12)

    def _bind_keys(self):
        self.root.bind("<Control-s>", self._save_now)
        self.root.bind_all("<<Copy>>", self._remember_clipboard_after_copy, add="+")
        self.root.bind_all("<Control-c>", self._remember_clipboard_after_copy, add="+")
        self.root.bind_all("<Control-Insert>", self._remember_clipboard_after_copy, add="+")

    def _remember_clipboard_after_copy(self, event=None):
        # Let the focused Tk Text widget complete its normal copy operation
        # before recording text that may need Windows ownership transfer.
        def remember() -> None:
            self._copied_text = text_from_tk_clipboard(self.root)
        try:
            self.root.after_idle(remember)
        except tk.TclError:
            pass

    def _on_close(self) -> None:
        text = self._copied_text
        # Preserve only clipboard text copied by this app. We never replace an
        # unrelated external clipboard image/file format on application exit.
        if text:
            current = text_from_tk_clipboard(self.root)
            if current == text:
                preserved = preserve_windows_unicode_clipboard(text)
                log_event("clipboard_preserved_on_close", preserved=preserved, characters=len(text))
        self.root.destroy()

    # panel toggle
    def _toggle_panel(self, panel: str):
        if panel in self.visible_panels:
            if len(self.visible_panels) == 1:
                return
            self.visible_panels.remove(panel)
        else:
            self.visible_panels.add(panel)
        self._apply_panel_layout()

    def _apply_panel_layout(self):
        # Update button colors
        for panel, btn in self.panel_buttons.items():
            if panel in self.visible_panels:
                btn.configure(bg=btn._active_bg, fg=btn._active_fg)
            else:
                btn.configure(bg=btn._inactive_bg, fg="#171713")
        # Size-neutral: forget all, re-add visible in order, minsize 1, then place sashes clamped
        try:
            for pane in list(self.workspace.panes()):
                self.workspace.forget(pane)
        except Exception:
            pass
        order = ["source","messages","blocks"]
        for key in order:
            if key in self.visible_panels:
                try:
                    self.workspace.add(self.panes[key], minsize=1, width=300)
                except Exception:
                    pass
        self.root.after_idle(self._place_panes_sash)

    def _toggle_bench_panel(self):
        self._run_bench_both()

    def _switch_backend(self, kind: str):
        if kind == self.backend_kind.get():
            return
        try:
            # Projection IDs belong to one backend.  Materialize every active
            # projection before changing backend so no original cache is
            # attached to an unrelated ID in the new model.
            for block_id in self.projections.projected_block_ids():
                self.projections.restore(block_id)
        except ProjectionMergeConflict as exc:
            self.save_var.set("switch blocked: resolve projection edit")
            messagebox.showerror("Cannot switch backend", str(exc), parent=self.root)
            return
        except (ProjectionError, BlockNotFoundError) as exc:
            self.save_var.set("switch blocked")
            messagebox.showerror("Cannot switch backend", str(exc), parent=self.root)
            return

        text = self.backend.text()
        self.backend_kind.set(kind)
        self.backend = BACKENDS[kind]()
        self.backend.reset(text)
        self.projections = self._new_projection_manager()
        self.stats_patches = 0
        for btn in getattr(self, '_backend_buttons', []):
            if getattr(btn, '_kind', None) == kind:
                btn.configure(bg="#171713", fg="white")
            else:
                btn.configure(bg="#ece9de", fg="#171713")
        self.backend_name_var.set(self.backend.name)
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self.before_states.pop(self.source_text, None)
        # Render only the freshly parsed tree.  No block view or parser ID from
        # the previous backend is reused after this point.
        self._refresh_tree_from_backend(preserve_ids=False)
        self._render_messages()
        self._render_blocks()
        self._schedule_status()
        log_event("gui_backend_switched", backend=kind, document_chars=len(text))

    def _state_dir(self) -> Path:
        path = self.working_root / ".singletext"
        path.mkdir(parents=True, exist_ok=True)
        return path

    def _inline_image_cache_path(self) -> Path:
        return self._state_dir() / "inline-image-originals.json"

    def _new_projection_manager(self) -> ProjectionManager:
        state_dir = self._state_dir()
        return ProjectionManager(
            self.backend,
            working_root=self.working_root,
            originals=OriginalsStore(state_dir / "block-projection-originals.json"),
            file_registry=FileSystemRegistry(self.working_root, state_dir / "file-bindings.json"),
        )

    def _refresh_tree_from_backend(self, *, preserve_ids: bool = True):
        """Build a new UI tree from current source, never stale card IDs."""
        previous = self.tree if preserve_ids and hasattr(self, "tree") else None
        self.tree = chatml_parse(self.backend.text(), previous)

    # edits
    def _on_source_key(self, event):
        self.before_states[self.source_text] = {"value": self.source_text.get("1.0","end-1c")}

    def _on_source_modified(self, event=None):
        if self._updating: return
        if not self.source_text.edit_modified(): return
        self.source_text.edit_modified(False)
        new = self.source_text.get("1.0","end-1c")
        delta = derive_delta(self.before_states.pop(self.source_text, None), self.known_values.get(self.source_text,""), new)
        self.known_values[self.source_text] = new
        self._apply_edit(delta["start"], delta["end"], delta["inserted"], self.source_text)

    def _process_block_input(self, area: tk.Text, block_id: str):
        if not area.winfo_exists(): return
        self.tree = chatml_parse(self.backend.text(), self.tree)
        block = next((b for b in self.tree.get("blocks",[]) if b.get("id")==block_id), None)
        if not block: return
        txt = area.get("1.0","end-1c")
        delta = derive_delta(self.before_states.pop(area, None), self.known_values.get(area,""), txt)
        self.known_values[area] = txt
        self._apply_edit(block.get("bodyStart",0)+delta["start"], block.get("bodyStart",0)+delta["end"], delta["inserted"], area)

    def _process_message_input(self, area: tk.Text, msg_id: str):
        if not area.winfo_exists(): return
        self.tree = chatml_parse(self.backend.text(), self.tree)
        msg = next((m for m in self.tree.get("messages",[]) if m.get("id")==msg_id), None)
        if not msg: return
        txt = area.get("1.0","end-1c")
        delta = derive_delta(self.before_states.pop(area, None), self.known_values.get(area,""), txt)
        self.known_values[area] = txt
        self._apply_edit(msg.get("bodyStart",0)+delta["start"], msg.get("bodyStart",0)+delta["end"], delta["inserted"], area)

    def _invalidate_inline_image_state_for_edit(self, start: int, end: int) -> None:
        for image in self.tree.get("images", []):
            image_start = int(image.get("start", -1))
            image_end = int(image.get("end", -1))
            if start <= image_end and end >= image_start:
                image_id = str(image.get("id", ""))
                self.inline_image_modes.pop(image_id, None)
                self.inline_image_originals.delete(image_id)

    def _apply_edit(self, start: int, end: int, inserted: str, origin):
        # Tk may emit a modified notification after a programmatic widget
        # refresh even though its value has not changed. Do not turn that into
        # a no-op source edit that clears a reversible image cache.
        if start == end and not inserted:
            return
        self._invalidate_inline_image_state_for_edit(start, end)
        try:
            self.backend.apply_edit({"start":start,"end":end,"inserted":inserted})
        except Exception:
            return
        self.stats_patches += 1
        self._schedule_projections()
        self._schedule_status()
        self._schedule_save()

    def _set_text_without_scroll(self, widget: tk.Text, text: str):
        self._updating = True
        try:
            try:
                yv = widget.yview()
            except Exception:
                yv = (0.0,1.0)
            widget.edit_modified(False)
            widget.delete("1.0","end")
            widget.insert("1.0", text)
            try:
                widget.yview_moveto(yv[0])
            except Exception:
                pass
            widget.edit_modified(False)
            self.known_values[widget] = text
        finally:
            self._updating = False

    def _sync_label_var(self):
        try:
            self.backend_name_var.set(self.backend.name)
        except Exception:
            pass
        kind = self.backend_kind.get()
        for btn in getattr(self, '_backend_buttons', []):
            try:
                if getattr(btn, '_kind', None) == kind:
                    btn.configure(bg="#171713", fg="white")
                else:
                    btn.configure(bg="#ece9de", fg="#171713")
            except Exception:
                pass

    def _sync_blocks(self):
        try:
            if hasattr(self.backend, "pump"):
                try:
                    while self.backend.pump.depth:
                        self.backend.pump.drain()
                except Exception:
                    pass
            txt = self.backend.text()
            self.tree = chatml_parse(txt, getattr(self, 'tree', None))
            compat = []
            for b in self.tree.get("blocks", []):
                compat.append({"id": b.get("id",""), "name": b.get("name") or b.get("title",""), "title": b.get("title", ""), "body_start": b.get("bodyStart",0), "body_end": b.get("bodyEnd",0), "bodyStart": b.get("bodyStart",0), "bodyEnd": b.get("bodyEnd",0)})
            self.blocks = compat
        except Exception:
            try:
                raw = list(self.backend.scan())
                blks = []
                for bb in raw:
                    if isinstance(bb, dict):
                        blks.append(bb)
                    else:
                        blks.append({"id": getattr(bb, "id", ""), "name": getattr(bb, "name", ""), "body_start": getattr(bb, "body_start", 0), "body_end": getattr(bb, "body_end", 0), "bodyStart": getattr(bb, "body_start", 0), "bodyEnd": getattr(bb, "body_end", 0)})
                self.blocks = blks
            except Exception:
                self.blocks = []

    def _schedule_projections(self, delay: int = 0):
        if self.proj_after:
            self.root.after_cancel(self.proj_after)
        self.proj_after = self.root.after(delay, self._flush_projections)

    def _flush_projections(self):
        self.proj_after = None
        if hasattr(self.backend, "pump"):
            try:
                while self.backend.pump.depth:
                    self.backend.pump.drain()
            except Exception:
                pass
        text = self.backend.text()
        if self.root.focus_get() is not self.source_text:
            cur = self.source_text.get("1.0","end-1c")
            if cur != text:
                self._set_text_without_scroll(self.source_text, text)

        self.tree = chatml_parse(text, self.tree)

        # Messages: title (role) and range always updated, body if not focused
        cur_msg_ids = [m.get("id") for m in self.tree.get("messages",[])]
        if cur_msg_ids != self._prev_message_ids:
            self._render_messages()
        else:
            for msg in self.tree.get("messages",[]):
                view = self.message_views.get(msg.get("id"))
                if not view: continue
                try:
                    view["title"].config(text=msg.get("role",""))
                    if "range" in view:
                        view["range"].config(text=f'{msg.get("bodyStart",0)}:{msg.get("bodyEnd",0)}')
                except Exception:
                    pass
                area = view["area"]
                if self.root.focus_get() is area:
                    continue
                body = text[msg.get("bodyStart",0):msg.get("bodyEnd",0)]
                if area.get("1.0","end-1c") != body:
                    self._set_text_without_scroll(area, body)

        # Blocks and inline-image cards retain their widgets while typing when
        # identities stay the same; a newly recognized image gets a new card.
        cur_block_ids = [b.get("id") for b in self.tree.get("blocks",[])]
        cur_image_ids = [image.get("id") for image in self.tree.get("images", [])]
        if cur_block_ids != self._prev_block_ids or cur_image_ids != self._prev_image_ids:
            self._render_blocks()
        else:
            for block in self.tree.get("blocks",[]):
                view = self.block_views.get(block.get("id"))
                if not view: continue
                try:
                    view["title"].config(text=self._block_header_label(block))
                    view["range"].config(text=f'{block.get("bodyStart",0)}:{block.get("bodyEnd",0)}')
                except Exception:
                    pass
                area = view["area"]
                if self.root.focus_get() is area:
                    continue
                body = text[block.get("bodyStart",0):block.get("bodyEnd",0)]
                if area.get("1.0","end-1c") != body:
                    self._set_text_without_scroll(area, body)
            for image in self.tree.get("images", []):
                self._update_inline_image_card(image, text)

    def _render_messages(self):
        for child in list(self.messages_inner.children.values()):
            child.destroy()
        self.message_views.clear()
        msgs = self.tree.get("messages",[])
        if not msgs:
            self._prev_message_ids = []
            lbl = tk.Label(self.messages_inner, text=f"No messages.\nAdd {START}system and {END}", fg="#77776d", bg="#f4f2eb", font=("ui-monospace",10), justify="center")
            lbl.pack(pady=40)
            return
        for idx, msg in enumerate(msgs):
            row = tk.Frame(self.messages_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32); heading.pack(fill="x"); heading.pack_propagate(False)
            tk.Label(heading, text=str(idx+1).zfill(2), font=("ui-monospace",9,"bold"), fg="#ff5b35", bg="#f4f2eb").pack(side="left", padx=6)
            title = tk.Label(heading, text=msg.get("role",""), font=("ui-monospace",10,"bold"), bg="#f4f2eb", anchor="w")
            title.pack(side="left", fill="x", expand=True, padx=6)
            range_lbl = tk.Label(heading, text=f'{msg.get("bodyStart",0)}:{msg.get("bodyEnd",0)}', font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)
            close_state = "UNFINISHED" if not msg.get("closed",False) else "CLOSED"
            tk.Label(heading, text=close_state, font=("ui-monospace",7), fg="#77776d", bg="#f4f2eb").pack(side="right")
            area = tk.Text(row, wrap="word", height=6, font=("SFMono-Regular",11), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            area.pack(fill="both", expand=True)
            body = self.backend.text()[msg.get("bodyStart",0):msg.get("bodyEnd",0)]
            area.insert("1.0", body)
            self.known_values[area] = body
            area.bind("<Key>", lambda e, m=msg, a=area: self._on_message_key(m,a), add="+")
            area.bind("<<Modified>>", lambda e, m=msg, a=area: self._on_message_modified(m,a), add="+")
            self.message_views[msg.get("id")] = {"row":row, "area":area, "title":title, "range":range_lbl}
        self._prev_message_ids = [m.get("id") for m in msgs]

    def _render_blocks(self):
        for child in list(self.blocks_inner.children.values()):
            child.destroy()
        self.block_views.clear()
        self.image_views.clear()
        blocks = self.tree.get("blocks",[])
        images = self.tree.get("images", [])
        if not blocks and not images:
            self._prev_block_ids = []
            self._prev_image_ids = []
            lbl = tk.Label(self.blocks_inner, text="No Markdown code fences or image references\ninside the document.", fg="#77776d", bg="#f4f2eb", font=("ui-monospace",10), justify="center")
            lbl.pack(pady=40)
            return
        for idx, block in enumerate(blocks):
            row = tk.Frame(self.blocks_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32); heading.pack(fill="x"); heading.pack_propagate(False)
            tk.Label(heading, text=str(idx+1).zfill(2), font=("ui-monospace",9,"bold"), fg="#ff5b35", bg="#f4f2eb").pack(side="left", padx=6)
            title = tk.Label(heading, text=self._block_header_label(block), font=("ui-monospace",10,"bold"), bg="#f4f2eb", anchor="w")
            title.pack(side="left", fill="x", expand=True, padx=6)
            range_lbl = tk.Label(heading, text=f'{block.get("bodyStart",0)}:{block.get("bodyEnd",0)}', font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=5)
            tk.Button(heading, text="SYNC", width=5, font=("ui-monospace",7,"bold"), bg="#ece9de", relief="flat", command=lambda b=block: self._sync_block_file(b)).pack(side="right", padx=1)
            tk.Button(heading, text="LINK", width=5, font=("ui-monospace",7,"bold"), bg="#ece9de", relief="flat", command=lambda b=block: self._link_block_dialog(b)).pack(side="right", padx=1)
            backend_id = self._backend_block_id_for_card(block)
            active = self.projections.state(backend_id) if backend_id else None
            projection_var = tk.StringVar(value=active.projection_type.value if active else ProjectionType.FULL.value)
            projection_picker = ttk.Combobox(
                heading,
                textvariable=projection_var,
                values=[kind.value for kind in ProjectionType],
                state="readonly",
                width=10,
                font=("ui-monospace",8),
            )
            projection_picker.pack(side="right", padx=3)
            projection_picker.bind("<<ComboboxSelected>>", lambda e, b=block, v=projection_var: self._on_projection_selected(b, v))
            area = tk.Text(row, wrap="none", height=8, font=("SFMono-Regular",12), bg="#f4f2eb", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            area.pack(fill="both", expand=True)
            body = self.backend.text()[block.get("bodyStart",0):block.get("bodyEnd",0)]
            area.insert("1.0", body)
            self.known_values[area] = body
            area.bind("<Key>", lambda e, b=block, a=area: self._on_block_key(b,a), add="+")
            area.bind("<<Modified>>", lambda e, b=block, a=area: self._on_block_modified(b,a), add="+")
            if active and active.projection_type is ProjectionType.PREVIEW:
                self._render_image_preview(row, block)
            self.block_views[block.get("id")] = {
                "row":row, "area":area, "title":title, "range":range_lbl,
                "projection":projection_var,
            }
        for index, image in enumerate(images):
            self._render_inline_image_card(index, image)
        self._prev_block_ids = [b.get("id") for b in blocks]
        self._prev_image_ids = [image.get("id") for image in images]

    def _block_header_label(self, card: Dict[str, Any]) -> str:
        """Show the active disk binding, not an arbitrary prose label, in headers."""
        block_id = self._backend_block_id_for_card(card)
        if block_id:
            binding = self.projections.files.binding(block_id)
            if binding is not None:
                target = Path(binding.file_path)
                try:
                    shown = target.relative_to(self.working_root).as_posix()
                except ValueError:
                    shown = str(target)
                return f"FILE: {shown}  |  {block_card_label(card)}"
        return f"PATH: {self._suggest_link_path(card)}  |  {block_card_label(card)}"

    def _suggest_link_path(self, card: Dict[str, Any]) -> str:
        name = str(card.get("name") or "").strip()
        if name and Path(name).suffix:
            return name
        title = str(card.get("title") or "").strip().lower()
        extensions = {
            "c": "c", "cpp": "cpp", "c++": "cpp", "css": "css", "go": "go",
            "html": "html", "java": "java", "javascript": "js", "js": "js",
            "json": "json", "python": "py", "py": "py", "rust": "rs", "rs": "rs",
            "shell": "sh", "sh": "sh", "sql": "sql", "typescript": "ts", "ts": "ts",
            "xml": "xml", "yaml": "yaml", "yml": "yml",
        }
        return f"untitled.{extensions.get(title, 'txt')}"

    def _image_by_id(self, image_id: str) -> Optional[Dict[str, Any]]:
        return next((image for image in self.tree.get("images", []) if image.get("id") == image_id), None)

    def _inline_image_source(self, image: Dict[str, Any]) -> str:
        text = self.backend.text()
        return text[int(image.get("start", 0)):int(image.get("end", 0))]

    def _inline_image_mode(self, image_id: str) -> str:
        return self.inline_image_modes.get(image_id, "preview")

    @staticmethod
    def _source_digest(source: str) -> str:
        return hashlib.sha256(source.encode("utf-8")).hexdigest()

    def _inline_original_entry(self, image_id: str, source: str, start: int):
        """Find a reversible Base64 source even if parser IDs were reassigned."""
        entry = self.inline_image_originals.get(image_id)
        digest = self._source_digest(source)
        if entry is not None:
            expected = entry.metadata.get("represented_sha256")
            nearby_edited_base64 = (
                source.lstrip().startswith("data:image/")
                and entry.metadata.get("mode") == "base64"
                and abs(int(entry.metadata.get("anchor_start", -10**9)) - start) <= 512
            )
            if expected == digest or nearby_edited_base64:
                return entry
        # Do not trust an ID alone: a persisted cache may outlive a reset or a
        # different document that happens to receive the same parser ID.
        digest = self._source_digest(source)
        matching = [
            item for item in self.inline_image_originals.snapshot().values()
            if item.metadata.get("represented_sha256") == digest
        ]
        if not matching:
            # A Base64 edit changes its string digest.  Keep a nearest-anchor
            # fallback so editing a representation does not sever its original.
            matching = [
                item for item in self.inline_image_originals.snapshot().values()
                if item.metadata.get("mode") == "base64"
                and abs(int(item.metadata.get("anchor_start", -10**9)) - start) <= 512
            ]
        if len(matching) != 1:
            return None
        entry = matching[0]
        self.inline_image_originals.set(image_id, entry.full_text, metadata=dict(entry.metadata))
        if entry.block_id != image_id:
            self.inline_image_originals.delete(entry.block_id)
        self.inline_image_modes[image_id] = "base64"
        return self.inline_image_originals.get(image_id)

    def _preview_photo(self, payload: bytes):
        """Decode common raster formats (including WebP/JPEG) for Tk display."""
        if Image is not None and ImageTk is not None:
            image = Image.open(io.BytesIO(payload))
            image.load()
            image.thumbnail((360, 220))
            return ImageTk.PhotoImage(image)
        return tk.PhotoImage(data=base64.b64encode(payload).decode("ascii"))

    def _queue_remote_image_fetch(self, image_id: str, source: str, status: tk.Label) -> bool:
        """Fetch a web image in the background and refresh its existing card."""
        if not source.lower().startswith(("http://", "https://")):
            return False
        if self.projections.images.has_remote_cache(source):
            return False
        error = getattr(self, "_remote_image_errors", {}).get(source)
        if error:
            status.config(text=f"Remote image unavailable: {error}  (click PREVIEW to retry)", image="")
            return True
        if source in self._remote_image_fetches:
            status.config(text="Fetching remote image…", image="")
            return True
        self._remote_image_fetches.add(source)
        status.config(text="Fetching remote image…", image="")

        def worker() -> None:
            error_text = ""
            try:
                self.projections.images.read(source)
            except Exception as exc:
                error_text = str(exc)

            def finish() -> None:
                self._remote_image_fetches.discard(source)
                if error_text:
                    if not hasattr(self, "_remote_image_errors"):
                        self._remote_image_errors = {}
                    self._remote_image_errors[source] = error_text
                image = self._image_by_id(image_id)
                if image is not None and self._inline_image_source(image) == source:
                    self._update_inline_image_card(image, self.backend.text())
            try:
                self.root.after(0, finish)
            except tk.TclError:
                pass

        Thread(target=worker, daemon=True, name="image-fetch").start()
        return True

    def _render_inline_image_card(self, index: int, image: Dict[str, Any]) -> None:
        image_id = str(image.get("id", ""))
        row = tk.Frame(self.blocks_inner, bg="#eef7ff", highlightbackground="#78a6c8", highlightthickness=1)
        row.pack(fill="x", pady=4, padx=2)
        heading = tk.Frame(row, bg="#eef7ff", height=30)
        heading.pack(fill="x"); heading.pack_propagate(False)
        tk.Label(heading, text=f"IMG {index + 1:02d}", font=("ui-monospace", 8, "bold"), fg="#185b88", bg="#eef7ff").pack(side="left", padx=6)
        title = tk.Label(heading, text="", font=("ui-monospace", 8, "bold"), bg="#eef7ff", anchor="w")
        title.pack(side="left", fill="x", expand=True, padx=4)
        for label, mode in (("STATS", "stats"), ("RESTORE", "full"), ("BASE64", "base64"), ("PREVIEW", "preview")):
            tk.Button(
                heading, text=label, width=7, font=("ui-monospace", 7, "bold"), bg="#d9ecf8", relief="flat",
                command=lambda i=image_id, m=mode: self._apply_inline_image_mode(i, m),
            ).pack(side="right", padx=1)
        area = tk.Text(row, wrap="none", height=3, font=("SFMono-Regular", 10), bg="#fffdf7", fg="#171713", insertbackground="#185b88", padx=10, pady=5)
        area.pack(fill="both", expand=True, padx=1)
        source = self._inline_image_source(image)
        area.insert("1.0", source)
        self.known_values[area] = source
        area.bind("<Key>", lambda e, i=image_id, a=area: self._on_inline_image_key(i, a), add="+")
        area.bind("<<Modified>>", lambda e, i=image_id, a=area: self._on_inline_image_modified(i, a), add="+")
        status = tk.Label(row, text="", font=("ui-monospace", 8), fg="#486270", bg="#eef7ff", anchor="w", justify="left")
        status.pack(fill="x", padx=10, pady=(0, 5))
        self.image_views[image_id] = {"row": row, "area": area, "title": title, "status": status}
        self._update_inline_image_card(image, self.backend.text())

    def _update_inline_image_card(self, image: Dict[str, Any], text: str) -> None:
        image_id = str(image.get("id", ""))
        view = self.image_views.get(image_id)
        if not view:
            return
        source = text[int(image.get("start", 0)):int(image.get("end", 0))]
        mode = self._inline_image_mode(image_id)
        view["title"].config(text=f"{str(image.get('kind', 'image')).upper()}  •  {mode.upper()}")
        area = view["area"]
        if self.root.focus_get() is not area and area.get("1.0", "end-1c") != source:
            self._set_text_without_scroll(area, source)
        if self._queue_remote_image_fetch(image_id, source, view["status"]):
            return
        try:
            info = self.projections.images.inspect(source)
            dimensions = "unknown" if info.width is None or info.height is None else f"{info.width}x{info.height}"
            message = f"{info.mime_type}  {dimensions}  {info.size_bytes:,} bytes  sha256:{info.sha256_16}"
            if mode == "stats":
                view["status"].config(text=f"STATS  {message}", image="")
                return
            _, payload = self.projections.images.read(source)
            photo = self._preview_photo(payload)
            view["status"].config(text=message, image=photo, compound="left", padx=6)
            view["status"].image = photo
        except Exception as exc:
            view["status"].config(text=f"Image pending/unavailable: {exc}", image="")

    def _on_inline_image_key(self, image_id: str, area: tk.Text) -> None:
        if area.winfo_exists():
            self.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_inline_image_modified(self, image_id: str, area: tk.Text) -> None:
        if self._updating or not area.winfo_exists() or not area.edit_modified():
            return
        area.edit_modified(False)
        image = self._image_by_id(image_id)
        if image is None:
            return
        current = area.get("1.0", "end-1c")
        delta = derive_delta(self.before_states.pop(area, None), self.known_values.get(area, ""), current)
        self.known_values[area] = current
        self._apply_edit(int(image["start"]) + delta["start"], int(image["start"]) + delta["end"], delta["inserted"], area)

    def _apply_inline_image_mode(self, image_id: str, mode: str) -> None:
        image = self._image_by_id(image_id)
        if image is None:
            return
        source = self._inline_image_source(image)
        containing_block = self._backend_block_containing_range(int(image["start"]), int(image["end"]))
        whole_block_image = bool(
            containing_block
            and int(containing_block.body_start) == int(image["start"])
            and int(containing_block.body_end) == int(image["end"])
        )
        try:
            # A direct image path that is the entire fenced-block body already
            # has a ProjectionManager cache. Reuse it instead of creating a
            # second inline cache, so either card's RESTORE action succeeds.
            if whole_block_image and mode == "base64":
                self.projections.apply(str(containing_block.id), ProjectionType.BASE64)
                self._refresh_after_projection()
                return
            if whole_block_image and mode == "full" and self.projections.state(str(containing_block.id)):
                self.projections.restore(str(containing_block.id))
                self._refresh_after_projection()
                return
            if mode == "base64":
                entry = self._inline_original_entry(image_id, source, int(image["start"]))
                original = entry.full_text if entry else source
                replacement = self.projections.images.to_data_url(original)
                self.inline_image_originals.set(
                    image_id,
                    original,
                    metadata={
                        "mode": "base64",
                        "anchor_start": int(image["start"]),
                        "represented_sha256": self._source_digest(replacement),
                    },
                )
                self.backend.apply_edit({"start": int(image["start"]), "end": int(image["end"]), "inserted": replacement})
                self.inline_image_modes[image_id] = "base64"
                log_event("inline_image_base64_applied", image_id=image_id, source_chars=len(original), represented_chars=len(replacement))
                self._refresh_after_projection()
                return
            if mode == "full":
                entry = self._inline_original_entry(image_id, source, int(image["start"]))
                if entry is None:
                    messagebox.showinfo(
                        "Restore image source",
                        "No cached path or URL is available for this Base64 value. "
                        "It may have been created before this editor session.",
                        parent=self.root,
                    )
                    return
                replacement = Base64Projection(self.projections.images).merge_edits(source, entry.full_text)
                self.backend.apply_edit({"start": int(image["start"]), "end": int(image["end"]), "inserted": replacement})
                self.inline_image_originals.delete(image_id)
                self.inline_image_modes.pop(image_id, None)
                log_event("inline_image_source_restored", image_id=image_id, restored_chars=len(replacement))
                self._refresh_after_projection()
                return
            if mode == "preview":
                self._remote_image_errors.pop(source, None)
            self.inline_image_modes[image_id] = mode
            self._render_blocks()
        except (ProjectionError, ValueError) as exc:
            messagebox.showerror("Image editor", str(exc), parent=self.root)

    def _backend_block_containing_range(self, start: int, end: int):
        for block in self.backend.scan():
            if int(block.body_start) <= start and end <= int(block.body_end):
                return block
        return None

    def _backend_block_id_for_card(self, card: Dict[str, Any]) -> Optional[str]:
        """Map a parser card to the current backend block by authoritative range."""
        start = int(card.get("bodyStart", -1))
        end = int(card.get("bodyEnd", -1))
        candidates = list(self.backend.scan())
        for block in candidates:
            if int(block.body_start) == start and int(block.body_end) == end:
                return str(block.id)
        # During a partial source edit the end range may be stale, but a unique
        # current body start remains a safe way to identify the same card.
        matching_start = [block for block in candidates if int(block.body_start) == start]
        if len(matching_start) == 1:
            return str(matching_start[0].id)
        return None

    def _on_projection_selected(self, card: Dict[str, Any], value: tk.StringVar) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            value.set(ProjectionType.FULL.value)
            self.save_var.set("projection unavailable: block changed")
            return
        try:
            self.projections.apply(block_id, ProjectionType(value.get()))
        except (ProjectionError, ProjectionMergeConflict, BlockNotFoundError) as exc:
            state = self.projections.state(block_id)
            value.set(state.projection_type.value if state else ProjectionType.FULL.value)
            self.save_var.set("projection rejected")
            messagebox.showerror("Projection", str(exc), parent=self.root)
            return
        self.stats_patches += 1
        self._refresh_after_projection()

    def _refresh_after_projection(self) -> None:
        """Rebuild cards after a manager mutation while retaining source authority."""
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self._refresh_tree_from_backend()
        self._render_messages()
        self._render_blocks()
        self._schedule_status()
        self._schedule_save()

    def _render_image_preview(self, row: tk.Frame, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            return
        panel = tk.Frame(row, bg="#fffdf7")
        panel.pack(fill="x", padx=8, pady=(0, 8))
        try:
            info = self.projections.preview_info(block_id)
            body = self.backend.text()[int(card.get("bodyStart", 0)):int(card.get("bodyEnd", 0))]
            mime_type, payload = self.projections.images.read(body)
            photo = self._preview_photo(payload)
            image = tk.Label(panel, image=photo, bg="#fffdf7")
            image.image = photo  # Keep the Tk image alive with its widget.
            image.pack(side="left", padx=(4, 10), pady=4)
            dimensions = "unknown" if info.width is None or info.height is None else f"{info.width}x{info.height}"
            tk.Label(
                panel,
                text=f"PREVIEW  {mime_type}  {dimensions}  {info.size_bytes:,} bytes",
                font=("ui-monospace", 8), fg="#77776d", bg="#fffdf7",
            ).pack(side="left", padx=4)
        except Exception as exc:
            tk.Label(
                panel,
                text=f"Preview unavailable: {exc}",
                font=("ui-monospace", 8), fg="#a13b28", bg="#fffdf7",
            ).pack(anchor="w", padx=4, pady=4)

    def _link_block_dialog(self, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            self.save_var.set("link unavailable: block changed")
            return
        default = self._suggest_link_path(card)
        path = simpledialog.askstring(
            "Link block to disk",
            f"Path (relative to {self.working_root}, or an absolute local path):",
            initialvalue=default,
            parent=self.root,
        )
        if not path:
            return
        raw_path = Path(path).expanduser()
        allow_external = False
        if raw_path.is_absolute():
            target = raw_path.resolve(strict=False)
            try:
                target.relative_to(self.working_root)
            except ValueError:
                if not target.exists():
                    allow_external = messagebox.askyesno(
                        "Create external file?",
                        f"Create and bind this block outside the project root?\n\n{target}",
                        parent=self.root,
                    )
                    if not allow_external:
                        return
        try:
            binding = self.projections.link_to_file(block_id, path, allow_external=allow_external)
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Link to disk", str(exc), parent=self.root)
            return
        self.save_var.set(f"linked {Path(binding.file_path).name}")
        self._render_blocks()
        log_event("gui_file_linked", block_id=block_id, path=binding.file_path)

    def _sync_block_file(self, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            self.save_var.set("sync unavailable: block changed")
            return
        if self.projections.files.binding(block_id) is None:
            self._link_block_dialog(card)
            return
        try:
            binding = self.projections.sync_to_disk(block_id)
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Sync to disk", str(exc), parent=self.root)
            return
        self.save_var.set(f"synced {Path(binding.file_path).name}")

    def _set_project_root(self) -> None:
        chosen = filedialog.askdirectory(
            title="Select project root",
            initialdir=str(self.working_root),
            parent=self.root,
            mustexist=True,
        )
        if not chosen:
            return
        cached_inline = self.inline_image_originals.snapshot()
        self.working_root = self.projections.set_working_root(chosen)
        relocated = OriginalsStore(self._inline_image_cache_path())
        for entry in cached_inline.values():
            relocated.set(entry.block_id, entry.full_text, metadata=entry.metadata)
        self.inline_image_originals = relocated
        self.save_var.set(f"project root: {self.working_root}")
        self._render_blocks()
        log_event("project_root_changed", path=str(self.working_root))

    def _open_project_root(self) -> None:
        self.working_root.mkdir(parents=True, exist_ok=True)
        try:
            if os.name == "nt":
                os.startfile(str(self.working_root))  # type: ignore[attr-defined]
            elif sys.platform == "darwin":
                subprocess.Popen(["open", str(self.working_root)])
            else:
                subprocess.Popen(["xdg-open", str(self.working_root)])
        except OSError as exc:
            messagebox.showerror("Open project folder", str(exc), parent=self.root)
            return
        self.save_var.set(f"opened {self.working_root}")
        log_event("project_root_open_requested", path=str(self.working_root))

    def _unique_default_path(self, suggestion: str, used: set[str]) -> str:
        candidate = Path(suggestion)
        if candidate.is_absolute():
            # Save All creates unlinked blocks in the project root by default;
            # an explicit external binding is preserved separately.
            candidate = Path(candidate.name)
        if not candidate.name:
            candidate = Path("untitled.txt")
        probe = candidate
        index = 2
        while probe.as_posix() in used:
            probe = candidate.with_name(f"{candidate.stem}_{index}{candidate.suffix}")
            index += 1
        used.add(probe.as_posix())
        return probe.as_posix()

    def _save_all_blocks(self) -> None:
        blocks = list(self.tree.get("blocks", []))
        if not blocks:
            self.save_var.set("no code blocks to save")
            return
        used_paths: set[str] = set()
        saved: list[str] = []
        failures: list[str] = []
        for card in blocks:
            block_id = self._backend_block_id_for_card(card)
            if not block_id:
                failures.append(str(card.get("name") or "unnamed"))
                continue
            try:
                binding = self.projections.files.binding(block_id)
                if binding is not None:
                    result = self.projections.sync_to_disk(block_id)
                else:
                    path = self._unique_default_path(self._suggest_link_path(card), used_paths)
                    result = self.projections.link_to_file(block_id, path)
                saved.append(result.file_path)
            except (OSError, ProjectionError, ValueError) as exc:
                failures.append(f"{card.get('name') or 'unnamed'}: {exc}")
        self._render_blocks()
        if failures:
            self.save_var.set(f"saved {len(saved)} block(s); {len(failures)} failed")
            messagebox.showwarning("Save all blocks", "\n".join(failures), parent=self.root)
        else:
            self.save_var.set(f"saved {len(saved)} block(s) to project root")
        log_event("gui_save_all_blocks", saved=len(saved), failed=len(failures), root=str(self.working_root))

    def _check_file_changes(self) -> None:
        try:
            changes = self.projections.poll_file_changes()
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Check linked files", str(exc), parent=self.root)
            return
        if not changes:
            self.save_var.set("linked files unchanged")
            return
        imported = False
        for change in changes:
            if change.kind == "deleted":
                messagebox.showwarning(
                    "Linked file deleted",
                    f"{change.path} was deleted. The editor content was not changed.",
                    parent=self.root,
                )
                continue
            answer = messagebox.askyesno(
                "External file change",
                f"Reload {change.path} into its linked block?\n\nChoose No to keep editor content.",
                parent=self.root,
            )
            if answer:
                try:
                    self.projections.accept_external_change(change)
                    imported = True
                except (ProjectionError, ValueError) as exc:
                    messagebox.showerror("Reload linked file", str(exc), parent=self.root)
        if imported:
            self._refresh_after_projection()
            self.save_var.set("external file changes loaded")
        else:
            self.save_var.set(f"{len(changes)} file conflict(s) pending")

    def _on_block_key(self, block, area):
        if not area.winfo_exists(): return
        self.before_states[area] = {"value": area.get("1.0","end-1c")}

    def _on_block_modified(self, block, area):
        if self._updating: return
        if not area.edit_modified(): return
        area.edit_modified(False)
        self._process_block_input(area, block.get("id"))

    def _on_message_key(self, msg, area):
        if not area.winfo_exists(): return
        self.before_states[area] = {"value": area.get("1.0","end-1c")}

    def _on_message_modified(self, msg, area):
        if self._updating: return
        if not area.edit_modified(): return
        area.edit_modified(False)
        self._process_message_input(area, msg.get("id"))

    def _schedule_status(self, delay: int = 0):
        if self.status_after:
            self.root.after_cancel(self.status_after)
        self.status_after = self.root.after(delay, self._flush_status)

    def _flush_status(self):
        self.status_after = None
        text = self.backend.text()
        self.doc_var.set(f"{len(text)} chars")
        self.source_info_var.set(f"{len(text)} chars")
        try:
            self.message_info_var.set(f"{len(self.tree.get('messages',[]))} items")
            self.block_info_var.set(f"{len(self.tree.get('blocks',[]))} items")
            self.message_var.set(f"{len(self.tree.get('messages',[]))} messages")
            self.block_var.set(f"{len(self.tree.get('blocks',[]))} blocks")
        except Exception:
            pass
        self.patch_var.set(f"{self.stats_patches} patches")

    def _schedule_save(self):
        if self.save_after:
            self.root.after_cancel(self.save_after)
        self.save_var.set("modified")
        self.save_after = self.root.after(1200, self._save_now)

    def _save_now(self, event=None):
        self.save_var.set("saved local")

    def _reset_document(self):
        self.backend.reset(SAMPLE)
        self.projections = self._new_projection_manager()
        self.stats_patches = 0
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self.before_states.pop(self.source_text, None)
        self.inline_image_modes.clear()
        self._refresh_tree_from_backend(preserve_ids=False)
        self._render_messages()
        self._render_blocks()
        self._schedule_status()

    def _run_bench_both(self):
        workload = self.bench_case_var.get()
        size = max(1, int(self.bench_size_var.get() or "40"))
        batch = max(1, int(self.bench_batch_var.get() or "20"))
        self.bench_status_var.set("running…")
        self.root.update_idletasks()
        lines = [f'Running system "{workload}" on both backends...\n', f'Workload={workload} size={size} batch={batch}\n', f'Visible: {", ".join(self.visible_panels)}\n\n']
        saved_kind = self.backend_kind.get()
        saved_text = self.source_text.get("1.0","end-1c")
        results = []

        def fmt(r):
            p95 = percentile(r.get("frames",[]), 0.95)
            mx = max(r.get("frames",[0])) if r.get("frames") else 0
            ok = r.get("check",{}).get("ok", False)
            st = "✅ PASS" if ok else "❌ FAIL"
            return f'[{r.get("name")}] {st}\n  total wall : {r.get("wall",0):.1f} ms\n  source size: {r.get("chars",0):,} chars\n  batches: {r.get("operations",0)}\n  p95: {p95:.2f} ms max: {mx:.2f} ms\n  parser: {r.get("check",{}).get("parsedMessages",0)}/{r.get("check",{}).get("messages",0)} msgs, {r.get("check",{}).get("parsedBlocks",0)}/{r.get("check",{}).get("blocks",0)} blocks\n'

        def run_one(kind, cb):
            self.backend_kind.set(kind)
            self.backend = BACKENDS[kind]()
            self.backend_name_var.set(self.backend.name)
            for btn in getattr(self, '_backend_buttons', []):
                btn.configure(bg="#171713" if getattr(btn,'_kind',None)==kind else "#ece9de", fg="white" if getattr(btn,'_kind',None)==kind else "#171713")
            self._set_text_without_scroll(self.source_text, "")
            self.known_values[self.source_text] = ""
            self.tree = chatml_parse("")
            self._render_messages(); self._render_blocks(); self.root.update()
            doc = build_bench_document(size, batch if workload=="mount" else 2)
            t0 = time.perf_counter()
            self.backend.reset(doc)
            self._set_text_without_scroll(self.source_text, self.backend.text())
            self.known_values[self.source_text] = self.backend.text()
            self.tree = chatml_parse(self.backend.text())
            self._render_messages(); self._render_blocks(); self.root.update()
            wall = (time.perf_counter()-t0)*1000
            frames=[]; ops=1
            if workload=="stream" and self.tree.get("blocks"):
                payload = "".join([chr(97+(i%26)) for i in range(size*10)])
                block = self.tree["blocks"][0]
                for at in range(0,len(payload),batch):
                    fs = time.perf_counter()
                    chunk = payload[at:at+batch]
                    try:
                        self.backend.apply_edit({"start":block["bodyEnd"],"end":block["bodyEnd"],"inserted":chunk})
                        self.tree = chatml_parse(self.backend.text(), self.tree)
                    except Exception:
                        pass
                    self._set_text_without_scroll(self.source_text, self.backend.text())
                    self.known_values[self.source_text]=self.backend.text()
                    self._render_messages(); self._render_blocks(); self.root.update()
                    frames.append((time.perf_counter()-fs)*1000)
                    ops+=1
                    block = self.tree["blocks"][0] if self.tree.get("blocks") else block
            pm = len(self.tree.get("messages",[])); pb = len(self.tree.get("blocks",[]))
            cm = len(self.message_views); cb_ = len(self.block_views)
            ok = (pm==size and pb==size and cm==size and cb_==size) if workload!="stream" else (pb>=1 and cb_>=1)
            res = {"name":self.backend.name,"wall":wall,"operations":ops,"frames":frames,"check":{"ok":ok,"parsedMessages":pm,"parsedBlocks":pb,"messages":size,"blocks":size},"chars":len(self.backend.text()),"kind":kind}
            cb(res)

        def after_first(r1):
            results.append(r1); lines.append(fmt(r1)); self._show_bench_output("\n".join(lines))
            self.root.after(200, lambda: run_one("slot" if r1["kind"]=="piece" else "piece", after_second))

        def after_second(r2):
            results.append(r2); lines.append(fmt(r2))
            if len(results)==2:
                a,b=results[0],results[1]
                faster = a if a["wall"]<=b["wall"] else b
                ratio = max(a["wall"],b["wall"])/max(1,min(a["wall"],b["wall"]))
                lines.append(f"\n── Comparison ──\nFaster total wall: {faster['name']} ({ratio:.2f}x)\n")
                if a.get("frames") and b.get("frames"):
                    p95a=percentile(a["frames"],0.95); p95b=percentile(b["frames"],0.95)
                    fp = a if p95a<=p95b else b
                    rp = max(p95a,p95b)/max(1,min(p95a,p95b))
                    lines.append(f"Faster p95: {fp['name']} ({rp:.2f}x)\n")
                lines.append(f"{'✅ Both PASS' if all(r['check']['ok'] for r in results) else '❌ Some FAIL'}\n")
            saved = BACKENDS[saved_kind]()
            saved.reset(saved_text)
            self.backend_kind.set(saved_kind); self.backend=saved; self.projections = self._new_projection_manager(); self.backend_name_var.set(self.backend.name)
            for btn in self._backend_buttons:
                btn.configure(bg="#171713" if getattr(btn,'_kind',None)==saved_kind else "#ece9de", fg="white" if getattr(btn,'_kind',None)==saved_kind else "#171713")
            self._set_text_without_scroll(self.source_text, self.backend.text())
            self.known_values[self.source_text]=self.backend.text()
            self.tree=chatml_parse(self.backend.text()); self._render_messages(); self._render_blocks()
            self.bench_status_var.set("done")
            self._show_bench_output("\n".join(lines))

        run_one("piece", after_first)

    def _show_bench_output(self, text: str):
        popup = tk.Toplevel(self.root); popup.title("System Benchmark — Both Backends"); popup.geometry("720x560"); popup.configure(bg="#fffdf7")
        header = tk.Frame(popup, bg="#d9f44a", height=40); header.pack(fill="x"); header.pack_propagate(False)
        tk.Label(header, text="System Benchmark Results (BOTH)", font=("Inter",12,"bold"), bg="#d9f44a").pack(side="left", padx=16, pady=8)
        tk.Button(header, text="×", font=("Inter",16), bg="#d9f44a", relief="flat", command=popup.destroy).pack(side="right", padx=12)
        out = tk.Text(popup, wrap="none", font=("SFMono-Regular",11), bg="#171713", fg="#f4f2eb", insertbackground="#ff5b35", padx=16, pady=12)
        out.insert("1.0", text); out.configure(state="disabled")
        vsb = ttk.Scrollbar(popup, orient="vertical", command=out.yview); out.configure(yscrollcommand=vsb.set); vsb.pack(side="right", fill="y"); out.pack(fill="both", expand=True)
        bf = tk.Frame(popup, bg="#fffdf7", height=40); bf.pack(fill="x"); bf.pack_propagate(False)
        tk.Button(bf, text="Close", bg="#171713", fg="white", font=("ui-monospace",10,"bold"), relief="flat", padx=16, command=popup.destroy).pack(side="right", padx=16, pady=8)

    def _run_stress_visual(self):
        scale = max(1, min(5, int(self.stress_scale_var.get() or "2")))
        self.bench_status_var.set("stress: starting...")
        self._runner = StressGuiRunner(self, scale, lambda k: PieceBackend() if k=="piece" else SlotBackend())
        self._runner.start()

def main():
    root = tk.Tk()
    app = SingleTextApp(root)
    root.mainloop()

if __name__ == "__main__":
    main()
