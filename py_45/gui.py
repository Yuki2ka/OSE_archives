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
from src.explorer_engine import ExplorerEngine, MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE
from src.file_blocks import is_binary_file
from src.audio_playback import AudioPlayback
from bench.stress_gui_runner import StressGuiRunner

# Directories the explorer tree never descends into.
EXPLORER_IGNORED_DIRS = {
    ".git", ".hg", ".svn", ".singletext", "__pycache__", "node_modules",
    ".venv", "venv", ".mypy_cache", ".pytest_cache", ".ruff_cache",
    "dist", "build", "target", ".idea", ".vscode",
}

# Sentinel stored in a lazy folder's placeholder row values (never its text),
# so a real file named "...loading" cannot be mistaken for it.
_LOADING_TAG = "__loading__"
_LINKED_ROOT = "__linked__"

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

        self.visible_panels = set(["explorer","source","messages","blocks"])
        self.panel_buttons: Dict[str, tk.Button] = {}
        self._panel_long_press_after = None
        self._panel_press_panel = None
        self.panes: Dict[str, tk.Frame] = {}
        self.block_views: Dict[str, Dict[str, Any]] = {}
        self.message_views: Dict[str, Dict[str, Any]] = {}
        self.image_views: Dict[str, Dict[str, Any]] = {}
        self.audio_views: Dict[str, Dict[str, Any]] = {}
        self.audio_players: Dict[str, AudioPlayback] = {}
        self._audio_completed: set[str] = set()
        self._prev_audio_ids: List[str] = []
        self.inline_image_originals = OriginalsStore(self._inline_image_cache_path())
        self.inline_image_modes: Dict[str, str] = {}
        self._remote_image_fetches: set[str] = set()
        self._remote_image_errors: Dict[str, str] = {}
        self._prev_block_ids: List[str] = []
        self._prev_message_ids: List[str] = []
        self._prev_image_ids: List[str] = []
        self._pane_order = ["explorer","source","messages","blocks"]
        self._last_fracs = {"explorer": 0.16, "source": 0.32, "messages": 0.27}

        # ── explorer state ──
        self.active_message_id: Optional[str] = None
        self.explorer = ExplorerEngine(
            self.backend,
            self.working_root,
            state_path=self._state_dir() / "explorer-attachments.json",
            registry=self.projections.files,
        )
        self._explorer_hover: Optional[str] = None

        # ── card collapse state ──
        # Global per-panel default (the caption checkbox) plus per-card
        # overrides set by clicking a card's number label.
        self.collapse_messages_var = tk.BooleanVar(value=False)
        self.collapse_blocks_var = tk.BooleanVar(value=False)
        self.destroy_on_collapse = tk.BooleanVar(value=False)
        self.msg_collapse_override: Dict[str, bool] = {}
        self.block_collapse_override: Dict[str, bool] = {}

        self._build_topbar()
        self._build_bench_bar()
        self._build_workspace()
        self._build_statusbar()
        self._bind_keys()
        self._reset_document()
        self._apply_panel_layout()
        self._explorer_reload()
        self._schedule_status()

    # ── panel toggle (long press) ──
    _PANEL_LONG_PRESS_MS = 200

    def _panel_press(self, panel: str) -> None:
        if self._panel_long_press_after:
            try:
                self.root.after_cancel(self._panel_long_press_after)
            except Exception:
                pass
        self._panel_press_panel = panel
        self._panel_long_press_after = self.root.after(
            self._PANEL_LONG_PRESS_MS,
            lambda: self._panel_long_press_fire(panel),
        )

    def _panel_release(self, panel: str) -> None:
        if self._panel_long_press_after:
            try:
                self.root.after_cancel(self._panel_long_press_after)
            except Exception:
                pass
            self._panel_long_press_after = None
        if self._panel_press_panel == panel:
            self._panel_press_panel = None
            self._toggle_panel(panel)

    def _panel_leave(self, panel: str) -> None:
        if self._panel_long_press_after:
            try:
                self.root.after_cancel(self._panel_long_press_after)
            except Exception:
                pass
            self._panel_long_press_after = None
        self._panel_press_panel = None

    def _panel_long_press_fire(self, panel: str) -> None:
        self._panel_long_press_after = None
        self._panel_press_panel = None
        self.visible_panels = {panel}
        self._apply_panel_layout()

    def _toggle_panel(self, panel: str):
        if panel in self.visible_panels:
            if len(self.visible_panels) == 1:
                return
            self.visible_panels.remove(panel)
        else:
            self.visible_panels.add(panel)
        self._apply_panel_layout()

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
        for panel,label,abg,afg in [("explorer","EXPLORER","#2f6f4f","white"),("source","TEXT","#171713","white"),("messages","MESSAGES","#ff5b35","white"),("blocks","BLOCKS","#d9f44a","#171713")]:
            btn = tk.Label(toggles, text=label, width=10, font=("ui-monospace", 8, "bold"), relief="flat", bg=abg, fg=afg, padx=4, pady=2)
            btn.pack(side="left", padx=1)
            btn._panel = panel; btn._active_bg = abg; btn._active_fg = afg; btn._inactive_bg = "#ece9de"
            btn.bind("<ButtonPress-1>", lambda e, p=panel: self._panel_press(p))
            btn.bind("<ButtonRelease-1>", lambda e, p=panel: self._panel_release(p))
            btn.bind("<Leave>", lambda e, p=panel: self._panel_leave(p))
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

        self._build_explorer_pane()

        for key, title in [("source","01  Editable ChatML"),("messages","02  Editable messages"),("blocks","03  Editable blocks")]:
            pane = tk.Frame(self.workspace, bg="#fffdf7" if key=="source" else "#f4f2eb", highlightbackground="#171713", highlightthickness=1)
            self.panes[key] = pane
            caption = tk.Frame(pane, bg="#fffdf7" if key=="source" else "#f4f2eb")
            caption.pack(fill="x", padx=12, pady=(6,0))
            tk.Label(caption, text=title, font=("ui-monospace", 9, "bold"), anchor="w", bg="#fffdf7" if key=="source" else "#f4f2eb").pack(side="left")
            if key == "messages":
                tk.Checkbutton(
                    caption, text="collapse", variable=self.collapse_messages_var,
                    font=("ui-monospace",8), bg="#f4f2eb", activebackground="#f4f2eb",
                    command=lambda: self._on_collapse_all_toggled("messages"),
                ).pack(side="right")
            elif key == "blocks":
                tk.Checkbutton(
                    caption, text="collapse", variable=self.collapse_blocks_var,
                    font=("ui-monospace",8), bg="#f4f2eb", activebackground="#f4f2eb",
                    command=lambda: self._on_collapse_all_toggled("blocks"),
                ).pack(side="right")
                tk.Checkbutton(
                    caption, text="destroy on collapse", variable=self.destroy_on_collapse,
                    font=("ui-monospace",8), bg="#f4f2eb", activebackground="#f4f2eb",
                ).pack(side="right", padx=(0, 4))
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
                self._messages_scroll_pending = False
                self.messages_inner.bind(
                    "<Configure>",
                    lambda e: self._schedule_canvas_update("messages"),
                )
                self._messages_window = self.messages_canvas.create_window((0,0), window=self.messages_inner, anchor="nw")
                self.messages_canvas.bind(
                    "<Configure>",
                    lambda e: self._schedule_canvas_update("messages"),
                    add="+",
                )
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.messages_canvas.yview)
                self.messages_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.messages_canvas.pack(fill="both", expand=True)
            else:
                self.block_info_var = tk.StringVar(value="0 items")
                tk.Label(pane, textvariable=self.block_info_var, font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)
                self.blocks_canvas = tk.Canvas(pane, bg="#f4f2eb", highlightthickness=0)
                self.blocks_inner = tk.Frame(self.blocks_canvas, bg="#f4f2eb")
                self._blocks_scroll_pending = False
                self.blocks_inner.bind(
                    "<Configure>",
                    lambda e: self._schedule_canvas_update("blocks"),
                )
                self._blocks_window = self.blocks_canvas.create_window((0,0), window=self.blocks_inner, anchor="nw")
                self.blocks_canvas.bind(
                    "<Configure>",
                    lambda e: self._schedule_canvas_update("blocks"),
                    add="+",
                )
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.blocks_canvas.yview)
                self.blocks_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.blocks_canvas.pack(fill="both", expand=True)

        for k in self._pane_order:
            self.workspace.add(self.panes[k], minsize=1, width=300)
        self.root.after_idle(self._place_panes_sash)
        self.workspace.bind("<ButtonRelease-1>", self._on_sash_release)

    def _build_explorer_pane(self):
        pane = tk.Frame(self.workspace, bg="#f4f2eb", highlightbackground="#171713", highlightthickness=1)
        self.panes["explorer"] = pane
        tk.Label(pane, text="00  Explorer", font=("ui-monospace", 9, "bold"), anchor="w", bg="#f4f2eb").pack(fill="x", padx=12, pady=(6,0))
        self.explorer_info_var = tk.StringVar(value="target: none — click a message")
        tk.Label(pane, textvariable=self.explorer_info_var, font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)

        toolbar = tk.Frame(pane, bg="#f4f2eb")
        toolbar.pack(fill="x", padx=8, pady=(2,2))
        tk.Button(toolbar, text="⟳", width=2, font=("ui-monospace",8,"bold"), bg="#ece9de", relief="flat", command=self._explorer_reload).pack(side="left", padx=1)
        tk.Button(toolbar, text="CLEAR MSG", font=("ui-monospace",7,"bold"), bg="#ece9de", relief="flat", command=self._explorer_clear_message).pack(side="left", padx=1)
        tk.Label(toolbar, text="click mode cell: full→sig→none", font=("ui-monospace",7), fg="#77776d", bg="#f4f2eb").pack(side="right")

        wrap = tk.Frame(pane, bg="#f4f2eb")
        wrap.pack(fill="both", expand=True, padx=1, pady=1)
        self.explorer_tree = ttk.Treeview(wrap, columns=("mode",), selectmode="browse")
        self.explorer_tree.heading("#0", text="file", anchor="w")
        self.explorer_tree.heading("mode", text="mode", anchor="w")
        self.explorer_tree.column("#0", width=190, stretch=True)
        self.explorer_tree.column("mode", width=72, stretch=False, anchor="w")
        vsb = ttk.Scrollbar(wrap, orient="vertical", command=self.explorer_tree.yview)
        self.explorer_tree.configure(yscrollcommand=vsb.set)
        vsb.pack(side="right", fill="y")
        self.explorer_tree.pack(fill="both", expand=True)

        self.explorer_tree.tag_configure(MODE_FULL, background="#dcefe2")
        self.explorer_tree.tag_configure(MODE_SIGNATURE, background="#fdeed8")
        self.explorer_tree.tag_configure(MODE_MIXED, background="#eee9f6")
        self.explorer_tree.tag_configure("binary", foreground="#b0aca0")
        self.explorer_tree.tag_configure("missing", foreground="#a13b28")
        self.explorer_tree.tag_configure("linkedroot", foreground="#77776d")

        self.explorer_tree.bind("<Button-1>", self._explorer_on_click)
        self.explorer_tree.bind("<Double-Button-1>", self._explorer_on_double_click)
        self.explorer_tree.bind("<<TreeviewOpen>>", self._explorer_on_expand)
        self.explorer_tree.bind("<space>", self._explorer_on_space)

    def _visible_pane_keys(self) -> List[str]:
        return [k for k in self._pane_order if k in self.visible_panels]

    def _on_sash_release(self, event=None):
        """Remember each visible pane's width fraction from the sash coords."""
        try:
            w = self.workspace.winfo_width()
            if w <= 1: return
            keys = self._visible_pane_keys()
            previous = 0
            for index in range(len(keys) - 1):
                try:
                    pos = self.workspace.sash_coord(index)[0]
                except Exception:
                    continue
                frac = (pos - previous) / max(1, w)
                self._last_fracs[keys[index]] = max(0.05, min(0.8, frac))
                previous = pos
        except Exception:
            pass

    def _place_panes_sash(self):
        """Place sashes for any number of visible panes from stored fractions."""
        try:
            w = self.workspace.winfo_width()
            if w <= 1:
                self.root.after(50, self._place_panes_sash)
                return
            sash_w = max(1, int(self.workspace.cget("sashwidth")))
            keys = self._visible_pane_keys()
            n = len(keys)
            if n < 2:
                return
            fracs = [self._last_fracs.get(k, 1.0 / n) for k in keys[:-1]]
            total = sum(fracs)
            if total >= 0.95:  # keep room for the last pane
                fracs = [f * 0.9 / total for f in fracs]
            position = 0
            high = max(0, w - sash_w)
            for index, frac in enumerate(fracs):
                position += int(w * frac)
                target = max(0, min(high, position))
                try:
                    self.workspace.sash_place(index, target, 0)
                except Exception:
                    pass
                position = target + sash_w
        except Exception:
            pass

    def _schedule_canvas_update(self, which: str) -> None:
        pending_attr = f"_{which}_scroll_pending"
        if getattr(self, pending_attr, False):
            return
        setattr(self, pending_attr, True)
        self.root.after_idle(lambda: self._update_canvas_scrollregion(which))

    def _update_canvas_scrollregion(self, which: str) -> None:
        pending_attr = f"_{which}_scroll_pending"
        setattr(self, pending_attr, False)
        if which == "messages":
            canvas = self.messages_canvas
            inner = self.messages_inner
            window = self._messages_window
        else:
            canvas = self.blocks_canvas
            inner = self.blocks_inner
            window = self._blocks_window
        try:
            if not canvas.winfo_exists() or not inner.winfo_exists():
                return
            canvas.configure(scrollregion=canvas.bbox("all"))
            canvas.itemconfigure(window, width=canvas.winfo_width())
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
        for player in self.audio_players.values():
            player.close()
        text = self._copied_text
        # Preserve only clipboard text copied by this app. We never replace an
        # unrelated external clipboard image/file format on application exit.
        if text:
            current = text_from_tk_clipboard(self.root)
            if current == text:
                preserved = preserve_windows_unicode_clipboard(text)
                log_event("clipboard_preserved_on_close", preserved=preserved, characters=len(text))
        self.root.destroy()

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
        order = self._pane_order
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
        self.explorer.backend = self.backend
        self.explorer.registry = self.projections.files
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

        # Explorer records may lag behind hand edits (deleted chunks etc.).
        if self.explorer.reconcile(self.tree):
            self._explorer_refresh_modes()

        # Keep cards alive for metadata edits and reorder their existing rows.
        self._sync_message_cards(text)

        # Blocks and inline-image cards retain their widgets while typing when
        # identities stay the same; a newly recognized image gets a new card.
        cur_block_ids = [b.get("id") for b in self.tree.get("blocks",[])]
        cur_image_ids = [image.get("id") for image in self.tree.get("images", [])]
        cur_audio_ids = [audio.get("id") for audio in self.tree.get("audios", [])]
        if cur_audio_ids != self._prev_audio_ids:
            self._render_blocks()
            return
        if cur_block_ids != self._prev_block_ids or cur_image_ids != self._prev_image_ids:
            if not self._sync_block_card_order(cur_block_ids, cur_image_ids):
                self._render_blocks()
        if cur_block_ids == self._prev_block_ids and cur_image_ids == self._prev_image_ids:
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

    def _sync_block_card_order(self, block_ids: List[str], image_ids: List[str]) -> bool:
        """Move existing block rows for a message reorder without rebuilding."""
        if (set(block_ids) != set(self._prev_block_ids)
                or len(block_ids) != len(self._prev_block_ids)
                or set(image_ids) != set(self._prev_image_ids)
                or len(image_ids) != len(self._prev_image_ids)):
            return False
        try:
            for block_id in block_ids:
                view = self.block_views[block_id]
                view["row"].pack_forget()
                view["row"].pack(fill="x", pady=2, padx=2)
        except (KeyError, tk.TclError):
            return False
        self._prev_block_ids = block_ids
        self._prev_image_ids = image_ids
        return True

    def _sync_message_cards(self, text: str) -> None:
        """Patch message cards in place; only add/remove requires rebuilding."""
        msgs = self.tree.get("messages", [])
        ids = [m.get("id") for m in msgs]
        if set(ids) != set(self._prev_message_ids) or len(ids) != len(self._prev_message_ids):
            self._render_messages()
            return
        for idx, msg in enumerate(msgs):
            view = self.message_views.get(msg.get("id"))
            if not view:
                self._render_messages()
                return
            try:
                # Repacking moves the already-created row; it does not reset
                # text widgets, focus, or scroll position.
                view["row"].pack_forget()
                view["row"].pack(fill="x", pady=2, padx=2)
                view["num"].config(text=str(idx + 1).zfill(2))
                view["title"].config(text=msg.get("role", ""))
                view["range"].config(text=f'{msg.get("bodyStart", 0)}:{msg.get("bodyEnd", 0)}')
                view["up"].config(state="normal" if idx else "disabled")
                view["down"].config(state="normal" if idx < len(msgs) - 1 else "disabled")
            except tk.TclError:
                self._render_messages()
                return
            area = view["area"]
            if self.root.focus_get() is not area:
                body = text[msg.get("bodyStart", 0):msg.get("bodyEnd", 0)]
                if area.get("1.0", "end-1c") != body:
                    self._set_text_without_scroll(area, body)
        self._prev_message_ids = ids
        self._apply_active_message_highlight()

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
            message_id = msg.get("id")
            num = tk.Label(heading, text=str(idx+1).zfill(2), font=("ui-monospace",9,"bold"), fg="#ff5b35", bg="#f4f2eb", cursor="hand2")
            num.pack(side="left", padx=6)
            num.bind("<Button-1>", lambda e, mid=message_id: self._toggle_card_collapse("messages", mid))
            title = tk.Label(heading, text=msg.get("role",""), font=("ui-monospace",10,"bold"), bg="#f4f2eb", anchor="w", cursor="hand2")
            title.pack(side="left", fill="x", expand=True, padx=6)
            title.bind("<Button-1>", lambda e, mid=message_id: self._cycle_message_role(mid))
            tk.Button(heading, text="✕", width=2, font=("ui-monospace",8,"bold"), fg="#a13b28", bg="#f4f2eb", relief="flat",
                      command=lambda mid=message_id: self._delete_message(mid)).pack(side="right", padx=(1,4))
            down = tk.Button(heading, text="▼", width=2, font=("ui-monospace",7), bg="#ece9de", relief="flat",
                             state=("normal" if idx < len(msgs)-1 else "disabled"),
                             command=lambda mid=message_id: self._move_message(mid, +1))
            down.pack(side="right", padx=1)
            up = tk.Button(heading, text="▲", width=2, font=("ui-monospace",7), bg="#ece9de", relief="flat",
                           state=("normal" if idx > 0 else "disabled"),
                           command=lambda mid=message_id: self._move_message(mid, -1))
            up.pack(side="right", padx=1)
            range_lbl = tk.Label(heading, text=f'{msg.get("bodyStart",0)}:{msg.get("bodyEnd",0)}', font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)
            close_state = "UNFINISHED" if not msg.get("closed",False) else "CLOSED"
            tk.Label(heading, text=close_state, font=("ui-monospace",7), fg="#77776d", bg="#f4f2eb").pack(side="right")
            area = tk.Text(row, wrap="word", height=6, font=("SFMono-Regular",11), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            collapsed = self._card_collapsed("messages", message_id)
            if not collapsed:
                area.pack(fill="both", expand=True)
            body = self.backend.text()[msg.get("bodyStart",0):msg.get("bodyEnd",0)]
            area.insert("1.0", body)
            self.known_values[area] = body
            area.bind("<Key>", lambda e, m=msg, a=area: self._on_message_key(m,a), add="+")
            area.bind("<<Modified>>", lambda e, m=msg, a=area: self._on_message_modified(m,a), add="+")
            # Explorer targeting: focusing or clicking a card selects it as the
            # attach target for the explorer panel.
            area.bind("<FocusIn>", lambda e, mid=message_id: self._set_active_message(mid), add="+")
            for widget in (heading, range_lbl):
                widget.bind("<Button-1>", lambda e, mid=message_id: self._set_active_message(mid), add="+")
            self.message_views[message_id] = {
                "row": row, "area": area, "title": title, "range": range_lbl,
                "num": num, "up": up, "down": down,
            }
        self._prev_message_ids = [m.get("id") for m in msgs]
        self._apply_active_message_highlight()

    def _render_blocks(self):
        for player in self.audio_players.values():
            player.close()
        self.audio_players.clear()
        self.audio_views.clear()
        for child in list(self.blocks_inner.children.values()):
            child.destroy()
        self.block_views.clear()
        self.image_views.clear()
        blocks = self.tree.get("blocks",[])
        images = self.tree.get("images", [])
        audios = self.tree.get("audios", [])
        if not blocks and not images and not audios:
            self._prev_block_ids = []
            self._prev_image_ids = []
            lbl = tk.Label(self.blocks_inner, text="No Markdown code fences or image references\ninside the document.", fg="#77776d", bg="#f4f2eb", font=("ui-monospace",10), justify="center")
            lbl.pack(pady=40)
            return
        for idx, block in enumerate(blocks):
            row = tk.Frame(self.blocks_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32); heading.pack(fill="x"); heading.pack_propagate(False)
            card_id = block.get("id")
            num = tk.Label(heading, text=str(idx+1).zfill(2), font=("ui-monospace",9,"bold"), fg="#ff5b35", bg="#f4f2eb", cursor="hand2")
            num.pack(side="left", padx=6)
            num.bind("<Button-1>", lambda e, bid=card_id: self._toggle_card_collapse("blocks", bid))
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
            if not self._card_collapsed("blocks", card_id):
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
        for index, audio in enumerate(audios):
            self._render_inline_audio_card(index, audio)
        self._prev_audio_ids = [audio.get("id") for audio in audios]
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

    def _audio_by_id(self, audio_id: str) -> Optional[Dict[str, Any]]:
        return next((item for item in self.tree.get("audios", []) if item.get("id") == audio_id), None)

    def _audio_local_path(self, source: str) -> Path:
        value = source[7:] if source.lower().startswith("file://") else source
        path = Path(value)
        return path if path.is_absolute() else self.working_root / path

    @staticmethod
    def _audio_time(seconds: float) -> str:
        seconds = max(0, int(seconds)); return f"{seconds // 60}:{seconds % 60:02d}"

    def _render_inline_audio_card(self, index: int, audio: Dict[str, Any]) -> None:
        audio_id = str(audio.get("id", "")); source = str(audio.get("source", ""))
        row = tk.Frame(self.blocks_inner, bg="#f4edff", highlightbackground="#9172b8", highlightthickness=1)
        row.pack(fill="x", pady=2, padx=2)
        heading = tk.Frame(row, bg="#f4edff", height=28); heading.pack(fill="x"); heading.pack_propagate(False)
        tk.Label(heading, text=f"AUDIO {index + 1:02d}", font=("ui-monospace", 8, "bold"), fg="#5d3f85", bg="#f4edff").pack(side="left", padx=6)
        source_lbl = tk.Label(heading, text=source, font=("ui-monospace", 7), bg="#f4edff", anchor="w", fg="#7a5c96")
        source_lbl.pack(side="left", fill="x", expand=True, padx=6)
        autoplay = tk.BooleanVar(value=False)
        tk.Checkbutton(heading, text="autoplay next", variable=autoplay, bg="#f4edff", font=("ui-monospace", 7)).pack(side="right", padx=5)

        progress_frame = tk.Frame(row, bg="#f4edff"); progress_frame.pack(fill="x", padx=6, pady=(4, 0))
        progress_frame.columnconfigure(1, weight=1)
        position = tk.DoubleVar(value=0)
        current_time_lbl = tk.Label(progress_frame, text="0:00", bg="#f4edff", font=("ui-monospace", 8)); current_time_lbl.grid(row=0, column=0, sticky="w", padx=(0, 4))
        slider = tk.Scale(progress_frame, from_=0, to=1, orient="horizontal", showvalue=False, bg="#f4edff", highlightthickness=0, sliderrelief="flat", variable=position)
        slider.grid(row=0, column=1, sticky="ew")
        remain_time_lbl = tk.Label(progress_frame, text="-0:00", bg="#f4edff", font=("ui-monospace", 8)); remain_time_lbl.grid(row=0, column=2, sticky="e", padx=(4, 0))

        controls = tk.Frame(row, bg="#f4edff"); controls.pack(fill="x", padx=6, pady=2)
        skip_opts = [(-15, "-15s"), (-5, "-5s"), (None, "▶"), (5, "+5s"), (15, "+15s")]
        for delta, label in skip_opts:
            if delta is None:
                play_btn = tk.Button(controls, text=label, width=4, font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda i=audio_id: self._audio_play_pause(i))
                play_btn.pack(side="left", padx=1)
            else:
                tk.Button(controls, text=label, width=4, font=("ui-monospace", 7), bg="#ece9de", relief="flat", command=lambda i=audio_id, s=delta: self._audio_seek(i, s)).pack(side="left", padx=1)

        footer = tk.Frame(row, bg="#f4edff"); footer.pack(fill="x", padx=6, pady=(0, 4))
        footer.grid_columnconfigure(2, weight=1)
        total_time_lbl = tk.Label(footer, text="total 0:00", bg="#f4edff", font=("ui-monospace", 7)); total_time_lbl.grid(row=0, column=0, sticky="w")
        size_lbl = tk.Label(footer, text="", bg="#f4edff", font=("ui-monospace", 7), fg="#7a5c96"); size_lbl.grid(row=0, column=1, sticky="w", padx=(6, 0))
        volume = tk.DoubleVar(value=0.5)
        vol_slider = ttk.Scale(footer, from_=0, to=1, orient="horizontal", variable=volume)
        vol_slider.grid(row=0, column=2, sticky="ew", padx=(4, 0))
        vol_slider.configure(command=lambda value, i=audio_id: self._audio_volume(i, float(value)))
        tk.Label(footer, text="vol", bg="#f4edff", font=("ui-monospace", 7)).grid(row=0, column=3, sticky="e")

        status = tk.Label(row, text="not loaded", bg="#f4edff", anchor="w", font=("ui-monospace", 7), fg="#5d3f85"); status.pack(fill="x", padx=6, pady=(0, 3))
        slider.configure(command=lambda value, i=audio_id: self._audio_set_position(i, float(value)))
        self.audio_views[audio_id] = {
            "row": row, "position": position, "slider": slider,
            "current_time": current_time_lbl, "remain_time": remain_time_lbl,
            "total_time": total_time_lbl, "size": size_lbl,
            "status": status, "volume": volume, "autoplay": autoplay, "play_btn": play_btn,
        }

    def _audio_sync_play_button(self, player: "AudioPlayback", view: Dict[str, Any]) -> None:
        playing = False
        backend = getattr(player, "backend", None)
        if backend is not None:
            try:
                playing = bool(backend.playing)
            except Exception:
                pass
        view["play_btn"].config(text="❚❚" if playing else "▶")

    def _audio_ensure_player(self, audio_id: str, view: Dict[str, Any]) -> Optional[AudioPlayback]:
        player = self.audio_players.get(audio_id)
        if player is not None:
            return player
        audio = self._audio_by_id(audio_id)
        if audio is None:
            return None
        try:
            player = AudioPlayback()
            player.load(str(self._audio_local_path(str(audio["source"]))), float(view["volume"].get()))
            self.audio_players[audio_id] = player
            duration = player.duration
            if duration:
                view["slider"].configure(to=duration)
            size = self._audio_local_path(str(audio["source"])).stat().st_size
            view["status"].config(text=f"{player.backend}  {size:,} bytes")
            view["size"].config(text=f"{size:,} bytes")
            return player
        except Exception as exc:
            view["status"].config(text=f"Playback unavailable: {exc}")
            return None

    def _audio_play_pause(self, audio_id: str) -> None:
        audio = self._audio_by_id(audio_id); view = self.audio_views.get(audio_id)
        if audio is None or view is None: return
        player = self._audio_ensure_player(audio_id, view)
        if player is None:
            return
        try:
            player.play_pause()
            self._audio_sync_play_button(player, view)
            self._audio_tick(audio_id)
        except Exception as exc:
            view["status"].config(text=f"Playback unavailable: {exc}")

    def _audio_seek(self, audio_id: str, seconds: float) -> None:
        view = self.audio_views.get(audio_id)
        if not view:
            return
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.seek(seconds)
        self._audio_tick(audio_id)

    def _audio_set_position(self, audio_id: str, seconds: float) -> None:
        view = self.audio_views.get(audio_id)
        if not view:
            return
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.set_position(seconds)

    def _audio_volume(self, audio_id: str, volume: float) -> None:
        view = self.audio_views.get(audio_id)
        if not view:
            return
        view["volume"].set(volume)
        player = self._audio_ensure_player(audio_id, view)
        if player:
            player.set_volume(volume)

    def _audio_tick(self, audio_id: str) -> None:
        player = self.audio_players.get(audio_id); view = self.audio_views.get(audio_id)
        if not player or not view: return
        current, duration = player.position(), player.duration
        if duration:
            view["current_time"].config(text=self._audio_time(current))
            remain = max(0.0, duration - current)
            view["remain_time"].config(text=f"-{self._audio_time(remain)}")
            view["total_time"].config(text=f"total {self._audio_time(duration)}")
            view["position"].set(current)
            if current >= duration and audio_id not in self._audio_completed:
                self._audio_completed.add(audio_id)
                view["play_btn"].config(text="▶")
                if bool(view["autoplay"].get()):
                    ids = [str(item.get("id")) for item in self.tree.get("audios", [])]
                    try:
                        following = ids[ids.index(audio_id) + 1]
                    except (ValueError, IndexError):
                        following = ""
                    if following:
                        self._audio_play_pause(following)
            elif current < duration:
                self._audio_completed.discard(audio_id)
        try: self.root.after(250, lambda i=audio_id: self._audio_tick(i))
        except tk.TclError: pass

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
        # Rebase the explorer: fresh root, fresh per-root attachment store.
        self.explorer = ExplorerEngine(
            self.backend,
            self.working_root,
            state_path=self._state_dir() / "explorer-attachments.json",
            registry=self.projections.files,
        )
        self._explorer_reload()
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

    # ── message reorder / delete / collapse ─────────────────────────────

    ROLE_CYCLE = ["system", "assistant", "user", "tool"]

    def _cycle_message_role(self, message_id: str) -> None:
        """Click the role label: system → assistant → user → tool → …

        The role lives on the open-directive line, so this is one source
        edit.  Message ids embed the role, so every id-keyed state (active
        target, collapse override, explorer attachments) is re-keyed to the
        new id the parser assigns after the edit.
        """
        self._sync_current_tree()
        msgs = self.tree.get("messages", [])
        index = next((i for i, m in enumerate(msgs) if m.get("id") == message_id), None)
        if index is None:
            return
        msg = msgs[index]
        current = str(msg.get("role", ""))
        try:
            new_role = self.ROLE_CYCLE[(self.ROLE_CYCLE.index(current) + 1) % len(self.ROLE_CYCLE)]
        except ValueError:
            new_role = self.ROLE_CYCLE[0]  # custom role: start the cycle
        text = self.backend.text()
        open_start = int(msg.get("openStart", 0))
        open_end = int(msg.get("openEnd", open_start))
        line = text[open_start:open_end]
        after = len(START)
        if current and current != "unnamed":
            found = line.find(current, after)
            if found < 0:
                return  # malformed directive; do not guess
            role_start = open_start + found
            role_end = role_start + len(current)
        else:
            # Parser reports "unnamed" for an empty role; the directive line
            # has no role text, so insert directly after the marker.
            role_start = role_end = open_start + after
        self.backend.apply_edit({"start": role_start, "end": role_end, "inserted": new_role})
        self.stats_patches += 1

        # Parse against the prior tree.  The parser preserves identity from
        # the unchanged body, so cards and explorer attachments stay in place.
        self._flush_projections()
        self._explorer_update_target_label()
        self.save_var.set(f"role: {current or '?'} → {new_role}")
        log_event("gui_message_role_cycled", message_id=message_id, role=new_role)

    @staticmethod
    def _message_span(msg: Dict[str, Any]) -> tuple[int, int]:
        """Full source span of a message including its open/close directives."""
        start = int(msg.get("openStart", 0))
        end = int(msg.get("closeEnd", msg.get("bodyEnd", 0)))
        return start, end

    def _move_message(self, message_id: str, direction: int) -> None:
        """Swap a message with its neighbor in the source (single edit)."""
        self._sync_current_tree()
        msgs = self.tree.get("messages", [])
        index = next((i for i, m in enumerate(msgs) if m.get("id") == message_id), None)
        if index is None:
            return
        other = index + direction
        if other < 0 or other >= len(msgs):
            return
        first, second = (msgs[other], msgs[index]) if direction < 0 else (msgs[index], msgs[other])
        text = self.backend.text()
        a_start, a_end = self._message_span(first)
        b_start, b_end = self._message_span(second)
        if a_end > b_start:  # overlapping/malformed spans: refuse quietly
            self.save_var.set("cannot reorder: malformed message spans")
            return
        between = text[a_end:b_start]
        swapped = text[b_start:b_end] + between + text[a_start:a_end]
        self.backend.apply_edit({"start": a_start, "end": b_end, "inserted": swapped})
        self.stats_patches += 1
        self._set_active_message(message_id)
        # Bodies are unchanged; parser identities and existing cards are
        # retained, while _flush_projections repacks rows into their new order.
        self._flush_projections()
        log_event("gui_message_moved", message_id=message_id, direction=direction)

    def _delete_message(self, message_id: str) -> None:
        """Remove a message from the source; release its linked files first."""
        self._sync_current_tree()
        msg = next((m for m in self.tree.get("messages", []) if m.get("id") == message_id), None)
        if msg is None:
            return
        # Close attachments/bindings that live inside this message BEFORE the
        # blocks disappear (registry ids resolve against live blocks).
        for record in self.explorer.attachments_for_message(message_id):
            if record.mode != MODE_NONE:
                self.explorer.set_mode(
                    self.explorer.abs_path(record.path), self.tree, message_id, MODE_NONE,
                )
                self._sync_current_tree()
            self.explorer.store.delete(record.path, message_id)
        # Any remaining bindings on blocks of this message (manual LINKs).
        msg = next((m for m in self.tree.get("messages", []) if m.get("id") == message_id), None)
        if msg is None:
            return
        for card in list(self.tree.get("blocks", [])):
            if card.get("messageId") != message_id:
                continue
            backend_id = self._backend_block_id_for_card(card)
            if backend_id:
                try:
                    self.projections.files.unlink(backend_id)
                    self.projections.originals.delete(backend_id)
                except Exception:
                    pass
        start, end = self._message_span(msg)
        # Swallow one trailing blank separator line if present.
        text = self.backend.text()
        while end < len(text) and text[end] == "\n":
            end += 1
        self.backend.apply_edit({"start": start, "end": end, "inserted": ""})
        if self.active_message_id == message_id:
            self.active_message_id = None
        self.msg_collapse_override.pop(message_id, None)
        self.stats_patches += 1
        self._refresh_after_projection()
        self._explorer_refresh_modes()
        self._explorer_render_linked_section()
        self.save_var.set(f"deleted message {msg.get('role','?')}")
        log_event("gui_message_deleted", message_id=message_id)

    # ── collapse / expand ────────────────────────────────────────────────

    def _card_collapsed(self, panel: str, card_id: str) -> bool:
        override = (self.msg_collapse_override if panel == "messages" else self.block_collapse_override).get(card_id)
        if override is not None:
            return override
        var = self.collapse_messages_var if panel == "messages" else self.collapse_blocks_var
        return bool(var.get())

    def _toggle_card_collapse(self, panel: str, card_id: str) -> None:
        overrides = self.msg_collapse_override if panel == "messages" else self.block_collapse_override
        collapsed = not self._card_collapsed(panel, card_id)
        overrides[card_id] = collapsed
        views = self.message_views if panel == "messages" else self.block_views
        view = views.get(card_id)
        if not view:
            return
        area = view.get("area")
        if not area or not area.winfo_exists():
            return
        if collapsed:
            area.pack_forget()
        else:
            area.pack(fill="both", expand=True)

    def _on_collapse_all_toggled(self, panel: str) -> None:
        """Caption checkbox: apply to all cards and forget per-card overrides."""
        if panel == "messages":
            views = self.message_views
            override = self.msg_collapse_override
        else:
            views = self.block_views
            override = self.block_collapse_override

        if self.destroy_on_collapse.get():
            override.clear()
            if panel == "messages":
                self._render_messages()
            else:
                self._render_blocks()
            return

        target = bool(
            self.collapse_messages_var.get() if panel == "messages" else self.collapse_blocks_var.get()
        )
        override.clear()
        for card_id, view in views.items():
            area = view.get("area")
            if not area or not area.winfo_exists():
                continue
            if target:
                area.pack_forget()
            else:
                area.pack(fill="both", expand=True)

    # ── explorer panel ──────────────────────────────────────────────────

    def _set_active_message(self, message_id: Optional[str]) -> None:
        if message_id == self.active_message_id:
            return
        self.active_message_id = message_id
        self._apply_active_message_highlight()
        self._explorer_update_target_label()
        self._explorer_refresh_modes()

    def _active_message(self) -> Optional[Dict[str, Any]]:
        msgs = self.tree.get("messages", [])
        if not msgs:
            return None
        found = next((m for m in msgs if m.get("id") == self.active_message_id), None)
        return found

    def _apply_active_message_highlight(self) -> None:
        for message_id, view in self.message_views.items():
            row = view.get("row")
            if not row or not row.winfo_exists():
                continue
            if message_id == self.active_message_id:
                row.configure(highlightbackground="#2f6f4f", highlightthickness=2)
            else:
                row.configure(highlightbackground="#d6d2c5", highlightthickness=1)

    def _explorer_update_target_label(self) -> None:
        message = self._active_message()
        if message is None:
            self.explorer_info_var.set("target: none — click a message")
        else:
            ordinal = int(message.get("ordinal", 0)) + 1
            self.explorer_info_var.set(f"target: {message.get('role','?')} #{ordinal}")

    # ---- tree population (lazy, batched) ----

    def _explorer_reload(self) -> None:
        tree = self.explorer_tree
        tree.delete(*tree.get_children())
        self._explorer_populate(str(self.working_root), "")
        self._explorer_render_linked_section()
        self._explorer_update_target_label()

    def _explorer_populate(self, abs_dir: str, parent_iid: str) -> None:
        try:
            entries = sorted(os.listdir(abs_dir), key=str.lower)
        except OSError:
            return
        dirs, files = [], []
        for name in entries:
            path = os.path.join(abs_dir, name)
            if os.path.isdir(path):
                if name not in EXPLORER_IGNORED_DIRS:
                    dirs.append(path)
            else:
                files.append(path)
        self._explorer_insert_batch(parent_iid, dirs + files, 0)

    def _explorer_insert_batch(self, parent_iid: str, paths: List[str], start: int) -> None:
        try:
            if not self.root.winfo_exists():
                return
        except Exception:
            return
        tree = self.explorer_tree
        end = min(start + 200, len(paths))
        for i in range(start, end):
            path = os.path.normpath(paths[i])
            iid = path
            if tree.exists(iid):
                continue
            is_dir = os.path.isdir(path)
            tree.insert(parent_iid, "end", iid=iid, text=os.path.basename(path), values=("",))
            if is_dir:
                tree.insert(iid, "end", text="...loading", values=(_LOADING_TAG,))
            self._explorer_apply_row_mode(iid)
        if end < len(paths):
            self.root.after(1, lambda: self._explorer_insert_batch(parent_iid, paths, end))

    def _explorer_on_expand(self, event=None) -> None:
        iid = self.explorer_tree.focus()
        if not iid:
            return
        children = self.explorer_tree.get_children(iid)
        if children:
            values = self.explorer_tree.item(children[0], "values")
            if values and values[0] == _LOADING_TAG:
                self.explorer_tree.delete(children[0])
                self._explorer_populate(iid, iid)

    def _explorer_render_linked_section(self) -> None:
        """Top-level section listing attached files outside the working root."""
        tree = self.explorer_tree
        if tree.exists(_LINKED_ROOT):
            tree.delete(_LINKED_ROOT)
        external = self.explorer.external_paths()
        if not external:
            return
        tree.insert("", 0, iid=_LINKED_ROOT, text="LINKED FILES", values=("",), open=True, tags=("linkedroot",))
        for display in sorted(external):
            iid = os.path.normpath(display)
            if tree.exists(iid):
                continue
            tags = () if os.path.isfile(display) else ("missing",)
            tree.insert(_LINKED_ROOT, "end", iid=iid, text=display, values=("",), tags=tags)
            self._explorer_apply_row_mode(iid)

    # ---- mode display ----

    def _explorer_apply_row_mode(self, iid: str) -> None:
        tree = self.explorer_tree
        if not tree.exists(iid):
            return
        path = iid
        if os.path.isdir(path):
            mode = self.explorer.folder_mode(path, self.active_message_id)
        else:
            mode = self.explorer.mode_for(path, self.active_message_id)
        tree.set(iid, "mode", mode or "")
        tags = []
        if mode in (MODE_FULL, MODE_SIGNATURE, MODE_MIXED):
            tags.append(mode)
        if os.path.isfile(path) and is_binary_file(path):
            tags.append("binary")
        elif not os.path.exists(path):
            tags.append("missing")
        tree.item(iid, tags=tuple(tags))

    def _explorer_refresh_modes(self) -> None:
        """Recompute the mode column for every populated row."""
        tree = self.explorer_tree

        def visit(node: str) -> None:
            for child in tree.get_children(node):
                values = tree.item(child, "values")
                if values and values[0] == _LOADING_TAG:
                    continue
                if child != _LINKED_ROOT:
                    self._explorer_apply_row_mode(child)
                visit(child)

        visit("")

    # ---- interaction ----

    def _explorer_on_click(self, event) -> Optional[str]:
        tree = self.explorer_tree
        iid = tree.identify_row(event.y)
        if not iid or iid == _LINKED_ROOT:
            return None
        region = tree.identify_region(event.x, event.y)
        column = tree.identify_column(event.x)
        if region == "cell" and column == "#1":
            self._explorer_cycle_path(iid)
            return "break"
        return None

    def _explorer_on_space(self, event=None) -> Optional[str]:
        selection = self.explorer_tree.selection()
        if selection and selection[0] != _LINKED_ROOT:
            self._explorer_cycle_path(selection[0])
            return "break"
        return None

    def _explorer_on_double_click(self, event) -> Optional[str]:
        tree = self.explorer_tree
        iid = tree.identify_row(event.y)
        if not iid or not os.path.isfile(iid):
            return None
        try:
            if os.name == "nt":
                os.startfile(iid)  # type: ignore[attr-defined]
            elif sys.platform == "darwin":
                subprocess.Popen(["open", iid])
            else:
                subprocess.Popen(["xdg-open", iid])
        except OSError as exc:
            self.save_var.set(f"open failed: {exc}")
        return "break"

    def _explorer_target_id(self) -> Optional[str]:
        message = self._active_message()
        if message is not None:
            return str(message.get("id"))
        msgs = self.tree.get("messages", [])
        if msgs:
            # Fall back to the last message so a single-click flow still works.
            fallback = str(msgs[-1].get("id"))
            self._set_active_message(fallback)
            return fallback
        return None

    def _explorer_insertion_hint(self, message_id: str) -> Optional[int]:
        """Absolute source offset of the caret inside the target message, if any."""
        view = self.message_views.get(message_id)
        if not view:
            return None
        area = view.get("area")
        try:
            if self.root.focus_get() is not area:
                return None
            caret = int(area.count("1.0", area.index("insert"), "chars")[0])
        except Exception:
            return None
        message = next((m for m in self.tree.get("messages", []) if m.get("id") == message_id), None)
        if message is None:
            return None
        return int(message.get("bodyStart", 0)) + caret

    def _explorer_cycle_path(self, path: str) -> None:
        message_id = self._explorer_target_id()
        if not message_id:
            self.save_var.set("no message to attach to")
            return
        if os.path.isdir(path):
            self._explorer_cycle_folder(path, message_id)
            return
        self._sync_current_tree()
        result = self.explorer.cycle(
            path, self.tree, message_id,
            insert_at=self._explorer_insertion_hint(message_id),
        )
        self._explorer_after_ops([result], path)

    def _explorer_cycle_folder(self, folder: str, message_id: str) -> None:
        """Cycle every non-binary file under a folder to the folder's next mode."""
        current = self.explorer.folder_mode(folder, message_id)
        order = ["", MODE_FULL, MODE_SIGNATURE]
        try:
            target = order[(order.index(current if current in order else "")+1) % len(order)]
        except ValueError:
            target = MODE_FULL
        target_mode = target or MODE_NONE

        files: List[str] = []
        for dirpath, dirnames, filenames in os.walk(folder):
            dirnames[:] = [d for d in dirnames if d not in EXPLORER_IGNORED_DIRS]
            for name in sorted(filenames, key=str.lower):
                files.append(os.path.join(dirpath, name))
        results = []
        self._sync_current_tree()
        for path in files:
            if target_mode != MODE_NONE and is_binary_file(path):
                continue
            results.append(self.explorer.set_mode(path, self.tree, message_id, target_mode))
            # Every edit shifts offsets; re-parse before the next file.
            self._sync_current_tree()
        self._explorer_after_ops(results, folder)

    def _explorer_clear_message(self) -> None:
        """Detach every file attached to the active message."""
        message_id = self._explorer_target_id()
        if not message_id:
            return
        results = []
        self._sync_current_tree()
        for record in self.explorer.attachments_for_message(message_id):
            if record.mode != MODE_NONE:
                results.append(self.explorer.set_mode(
                    self.explorer.abs_path(record.path), self.tree, message_id, MODE_NONE,
                ))
                self._sync_current_tree()
        self._explorer_after_ops(results, "message")

    def _sync_current_tree(self) -> None:
        self.tree = chatml_parse(self.backend.text(), self.tree)

    def _explorer_after_ops(self, results: List[Any], label: str) -> None:
        changed = sum(1 for r in results if r.ok and r.changed)
        failed = [r.message for r in results if not r.ok]
        if failed:
            self.save_var.set(failed[0])
        elif results:
            last = results[-1]
            self.save_var.set(last.message or f"{label}: no change")
        if changed:
            self.stats_patches += len(results)
            self._refresh_after_projection()
        self._explorer_refresh_modes()
        self._explorer_render_linked_section()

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
        self.explorer.backend = self.backend
        self.explorer.registry = self.projections.files
        self.explorer.store.clear()
        self.active_message_id = None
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
