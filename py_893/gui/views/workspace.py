import tkinter as tk
from tkinter import ttk
from typing import List


class WorkspacePanel:
    def __init__(self, app):
        self.app = app

    def _build_workspace(self):
        self.app.workspace = tk.PanedWindow(self.app.root, orient="horizontal", sashwidth=7, bg="#d9f44a", showhandle=False)
        self.app.workspace.pack(fill="both", expand=True)

        self.app._build_explorer_pane()

        for key, title in [("source", "01  Editable ChatML"), ("messages", "02  Editable messages"), ("blocks", "03  Editable blocks")]:
            pane = tk.Frame(self.app.workspace, bg="#fffdf7" if key == "source" else "#f4f2eb", highlightbackground="#171713", highlightthickness=1)
            self.app.panes[key] = pane
            caption = tk.Frame(pane, bg="#fffdf7" if key == "source" else "#f4f2eb")
            caption.pack(fill="x", padx=12, pady=(6, 0))
            tk.Label(caption, text=title, font=("ui-monospace", 9, "bold"), anchor="w", bg="#fffdf7" if key == "source" else "#f4f2eb").pack(side="left")
            if key == "messages":
                tk.Checkbutton(
                    caption, text="collapse", variable=self.app.collapse_messages_var,
                    font=("ui-monospace", 8), bg="#f4f2eb", activebackground="#f4f2eb",
                    command=lambda: self.app._on_collapse_all_toggled("messages"),
                ).pack(side="right")
                tk.Button(
                    caption, text="NEW", font=("ui-monospace", 8, "bold"), bg="#ece9de", relief="flat",
                    command=self.app._msg_spawn_new
                ).pack(side="right", padx=2)
                tk.Button(
                    caption, text="OPEN", font=("ui-monospace", 8, "bold"), bg="#ece9de", relief="flat",
                    command=self.app._msg_import_file
                ).pack(side="right", padx=2)
            elif key == "blocks":
                tk.Checkbutton(
                    caption, text="collapse", variable=self.app.collapse_blocks_var,
                    font=("ui-monospace", 8), bg="#f4f2eb", activebackground="#f4f2eb",
                    command=lambda: self.app._on_collapse_all_toggled("blocks"),
                ).pack(side="right")
                tk.Checkbutton(
                    caption, text="destroy on collapse", variable=self.app.destroy_on_collapse,
                    font=("ui-monospace", 8), bg="#f4f2eb", activebackground="#f4f2eb",
                ).pack(side="right", padx=(0, 4))
            if key == "source":
                self.app._source_editor._build_source_editor(pane)
            elif key == "messages":
                self.app.message_info_var = tk.StringVar(value="0 items")
                tk.Label(pane, textvariable=self.app.message_info_var, font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)
                self.app.messages_canvas = tk.Canvas(pane, bg="#f4f2eb", highlightthickness=0)
                self.app.messages_inner = tk.Frame(self.app.messages_canvas, bg="#f4f2eb")
                self.app._messages_scroll_pending = False
                self.app.messages_inner.bind(
                    "<Configure>",
                    lambda e: self.app._schedule_canvas_update("messages"),
                )
                self.app._messages_window = self.app.messages_canvas.create_window((0, 0), window=self.app.messages_inner, anchor="nw")
                self.app.messages_canvas.bind(
                    "<Configure>",
                    lambda e: self.app._schedule_canvas_update("messages"),
                    add="+",
                )
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.app.messages_canvas.yview)
                self.app.messages_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.app.messages_canvas.pack(fill="both", expand=True)
            else:
                self.app.block_info_var = tk.StringVar(value="0 items")
                tk.Label(pane, textvariable=self.app.block_info_var, font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)
                self.app.blocks_canvas = tk.Canvas(pane, bg="#f4f2eb", highlightthickness=0)
                self.app.blocks_inner = tk.Frame(self.app.blocks_canvas, bg="#f4f2eb")
                self.app._blocks_scroll_pending = False
                self.app.blocks_inner.bind(
                    "<Configure>",
                    lambda e: self.app._schedule_canvas_update("blocks"),
                )
                self.app._blocks_window = self.app.blocks_canvas.create_window((0, 0), window=self.app.blocks_inner, anchor="nw")
                self.app.blocks_canvas.bind(
                    "<Configure>",
                    lambda e: self.app._schedule_canvas_update("blocks"),
                    add="+",
                )
                vsb = ttk.Scrollbar(pane, orient="vertical", command=self.app.blocks_canvas.yview)
                self.app.blocks_canvas.configure(yscrollcommand=vsb.set)
                vsb.pack(side="right", fill="y")
                self.app.blocks_canvas.pack(fill="both", expand=True)

        for k in self.app._pane_order:
            if k in self.app.visible_panels:
                try:
                    self.app.workspace.add(self.app.panes[k], minsize=1, width=300)
                except Exception:
                    pass

    def _visible_pane_keys(self) -> List[str]:
        return [k for k in self.app._pane_order if k in self.app.visible_panels]

    def _on_sash_release(self, event=None):
        try:
            w = self.app.workspace.winfo_width()
            if w <= 1:
                return
            keys = self._visible_pane_keys()
            previous = 0
            for index in range(len(keys) - 1):
                try:
                    pos = self.app.workspace.sash_coord(index)[0]
                except Exception:
                    continue
                frac = (pos - previous) / max(1, w)
                self.app._last_fracs[keys[index]] = max(0.05, min(0.8, frac))
                previous = pos
        except Exception:
            pass

    def _place_panes_sash(self):
        try:
            w = self.app.workspace.winfo_width()
            if w <= 1:
                self.app.root.after(50, self._place_panes_sash)
                return
            sash_w = max(1, int(self.app.workspace.cget("sashwidth")))
            keys = self._visible_pane_keys()
            n = len(keys)
            if n < 2:
                return
            fracs = [self.app._last_fracs.get(k, 1.0 / n) for k in keys[:-1]]
            total = sum(fracs)
            if total >= 0.95:
                fracs = [f * 0.9 / total for f in fracs]
            position = 0
            high = max(0, w - sash_w)
            for index, frac in enumerate(fracs):
                position += int(w * frac)
                target = max(0, min(high, position))
                try:
                    self.app.workspace.sash_place(index, target, 0)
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
        self.app.root.after_idle(lambda: self._update_canvas_scrollregion(which))

    def _update_canvas_scrollregion(self, which: str) -> None:
        pending_attr = f"_{which}_scroll_pending"
        setattr(self, pending_attr, False)
        canvas = self.app.messages_canvas if which == "messages" else self.app.blocks_canvas
        inner = self.app.messages_inner if which == "messages" else self.app.blocks_inner
        window = self.app._messages_window if which == "messages" else self.app._blocks_window
        try:
            if not canvas.winfo_exists() or not inner.winfo_exists():
                return
            canvas.configure(scrollregion=canvas.bbox("all"))
            canvas.itemconfigure(window, width=canvas.winfo_width())
        except Exception:
            pass

    def _apply_panel_layout(self):
        try:
            for pane in list(self.app.workspace.panes()):
                self.app.workspace.forget(pane)
        except Exception:
            pass
        order = self.app._pane_order
        for key in order:
            if key in self.app.visible_panels:
                try:
                    self.app.workspace.add(self.app.panes[key], minsize=1, width=300)
                except Exception:
                    pass
        self.app.root.after_idle(self._place_panes_sash)

    def _toggle_bench_panel(self):
        self.app._run_bench_both()
