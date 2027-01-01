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
import time
from typing import Any, Dict, List, Optional
import tkinter as tk
from tkinter import ttk

from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.chatml_parser import parse as chatml_parse, START, END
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

        self.backend_kind = tk.StringVar(value="piece")
        self.backend = BACKENDS["piece"]()
        self.backend.reset(SAMPLE)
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
        self._prev_block_ids: List[str] = []
        self._prev_message_ids: List[str] = []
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
        text = self.source_text.get("1.0","end-1c")
        self.backend_kind.set(kind)
        self.backend = BACKENDS[kind]()
        self.backend.reset(text)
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
        self.tree = chatml_parse(self.backend.text())
        self._render_messages()
        self._render_blocks()
        self._schedule_status()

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

    def _apply_edit(self, start: int, end: int, inserted: str, origin):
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

        # Blocks: title (lang name) and range always updated – fixes ```name not updating
        cur_block_ids = [b.get("id") for b in self.tree.get("blocks",[])]
        if cur_block_ids != self._prev_block_ids:
            self._render_blocks()
        else:
            for block in self.tree.get("blocks",[]):
                view = self.block_views.get(block.get("id"))
                if not view: continue
                try:
                    view["title"].config(text=block_card_label(block))
                    view["range"].config(text=f'{block.get("bodyStart",0)}:{block.get("bodyEnd",0)}')
                except Exception:
                    pass
                area = view["area"]
                if self.root.focus_get() is area:
                    continue
                body = text[block.get("bodyStart",0):block.get("bodyEnd",0)]
                if area.get("1.0","end-1c") != body:
                    self._set_text_without_scroll(area, body)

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
        blocks = self.tree.get("blocks",[])
        if not blocks:
            self._prev_block_ids = []
            lbl = tk.Label(self.blocks_inner, text="No Markdown code fences\ninside messages.", fg="#77776d", bg="#f4f2eb", font=("ui-monospace",10), justify="center")
            lbl.pack(pady=40)
            return
        for idx, block in enumerate(blocks):
            row = tk.Frame(self.blocks_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32); heading.pack(fill="x"); heading.pack_propagate(False)
            tk.Label(heading, text=str(idx+1).zfill(2), font=("ui-monospace",9,"bold"), fg="#ff5b35", bg="#f4f2eb").pack(side="left", padx=6)
            title = tk.Label(heading, text=block_card_label(block), font=("ui-monospace",10,"bold"), bg="#f4f2eb", anchor="w")
            title.pack(side="left", fill="x", expand=True, padx=6)
            range_lbl = tk.Label(heading, text=f'{block.get("bodyStart",0)}:{block.get("bodyEnd",0)}', font=("ui-monospace",8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)
            area = tk.Text(row, wrap="none", height=8, font=("SFMono-Regular",12), bg="#f4f2eb", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            area.pack(fill="both", expand=True)
            body = self.backend.text()[block.get("bodyStart",0):block.get("bodyEnd",0)]
            area.insert("1.0", body)
            self.known_values[area] = body
            area.bind("<Key>", lambda e, b=block, a=area: self._on_block_key(b,a), add="+")
            area.bind("<<Modified>>", lambda e, b=block, a=area: self._on_block_modified(b,a), add="+")
            self.block_views[block.get("id")] = {"row":row, "area":area, "title":title, "range":range_lbl}
        self._prev_block_ids = [b.get("id") for b in blocks]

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
        self.stats_patches = 0
        self._set_text_without_scroll(self.source_text, self.backend.text())
        self.known_values[self.source_text] = self.backend.text()
        self.before_states.pop(self.source_text, None)
        self.tree = chatml_parse(self.backend.text())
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
            self.backend_kind.set(saved_kind); self.backend=saved; self.backend_name_var.set(self.backend.name)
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
