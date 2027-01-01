"""Top bar component for SingleTextApp."""

from __future__ import annotations

import tkinter as tk

from src.clipboard import preserve_windows_unicode_clipboard, text_from_tk_clipboard
from src.telemetry import log_event


class TopBar:
    def __init__(self, app):
        self.app = app
        self.panel_buttons: dict[str, tk.Label] = {}
        app._panel_long_press_after = None
        app._panel_press_panel = None
        app._panel_click_after = None
        app._PANEL_LONG_PRESS_MS = 200
        app.panel_buttons = self.panel_buttons
        app.panel_state.buttons = self.panel_buttons

    def build(self):
        self._build_topbar()
        self._bind_keys()

    def _panel_click(self, panel):
        return self._panel_press(panel)

    def _panel_double_click(self, panel):
        return self._panel_long_press_fire(panel)

    def _panel_click_fire(self, panel):
        return self._panel_release(panel)

    def _build_topbar(self):
        top = tk.Frame(self.app.root, height=66, bg="#fffdf7", highlightbackground="#171713", highlightthickness=1)
        top.pack(fill="x")
        top.pack_propagate(False)
        brand = tk.Frame(top, bg="#fffdf7")
        brand.pack(side="left", fill="y")
        tk.Label(brand, text="SingleText / ChatML", font=("Inter", 14, "bold"), bg="#fffdf7").pack(anchor="w", padx=20, pady=(10, 0))
        self.app.backend_name_var = tk.StringVar(value=self.app.backend.name)
        tk.Label(brand, textvariable=self.app.backend_name_var, font=("ui-monospace", 8), fg="#77776d", bg="#fffdf7").pack(anchor="w", padx=20)

        actions = tk.Frame(top, bg="#fffdf7")
        actions.pack(side="right", fill="y", padx=8)

        bf = tk.Frame(actions, bg="#fffdf7")
        bf.pack(side="left", padx=12)
        tk.Label(bf, text="SYNC BACKEND", font=("ui-monospace", 7, "bold"), fg="#77776d", bg="#fffdf7").pack(anchor="w")
        sw = tk.Frame(bf, bg="#fffdf7")
        sw.pack()
        self.app._backend_buttons = []
        for kind, label in [("message", "MessageStore"), ("piece", "PieceTable"), ("slot", "SyncPump")]:
            b = tk.Button(sw, text=label, width=12, font=("ui-monospace", 8, "bold"), relief="flat", bg="#ece9de", fg="#171713", command=lambda k=kind: self.app._switch_backend(k))
            b.pack(side="left", padx=1)
            if kind == self.app.backend_kind.get():
                b.configure(bg="#171713", fg="white")
            b._kind = kind
            self.app._backend_buttons.append(b)

        pf = tk.Frame(actions, bg="#fffdf7")
        pf.pack(side="left", padx=12)
        tk.Label(pf, text="PANELS", font=("ui-monospace", 7, "bold"), fg="#77776d", bg="#fffdf7").pack(anchor="w")
        toggles = tk.Frame(pf, bg="#fffdf7")
        toggles.pack()
        for panel, label, abg, afg in [
            ("explorer", "EXPLORER", "#2f6f4f", "white"),
            ("source", "TEXT", "#171713", "white"),
            ("messages", "MESSAGES", "#ff5b35", "white"),
            ("blocks", "BLOCKS", "#d9f44a", "#171713"),
        ]:
            btn = tk.Label(toggles, text=label, width=10, font=("ui-monospace", 8, "bold"), relief="flat", bg=abg, fg=afg, padx=4, pady=2)
            btn.pack(side="left", padx=1)
            btn._panel = panel
            btn._active_bg = abg
            btn._active_fg = afg
            btn._inactive_bg = "#ece9de"
            btn.bind("<ButtonPress-1>", lambda e, p=panel: self._panel_press(p))
            btn.bind("<ButtonRelease-1>", lambda e, p=panel: self._panel_release(p))
            btn.bind("<Leave>", lambda e, p=panel: self._panel_leave(p))
            self.panel_buttons[panel] = btn

        tk.Button(actions, text="MODELS", font=("ui-monospace", 8, "bold"), width=8, bg="#eef7ff", relief="flat", command=self.app._llm_discover_models).pack(side="left", padx=4)
        tk.Button(actions, text="SEND LLM", font=("ui-monospace", 8, "bold"), width=9, bg="#2f6f4f", fg="white", relief="flat", command=self.app._llm_send_current_chat).pack(side="left", padx=4)
        tk.Button(actions, text="IMAGINE KV", font=("ui-monospace", 8, "bold"), width=11, bg="#dff3e6", relief="flat", command=self.app._kv_mark_inferred).pack(side="left", padx=4)
        tk.Button(actions, text="SET FOLDER", font=("ui-monospace", 8, "bold"), width=10, bg="#fffdf7", relief="flat", command=self.app._set_project_root).pack(side="left", padx=4)
        tk.Button(actions, text="FOLDER", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self.app._open_project_root).pack(side="left", padx=4)
        tk.Button(actions, text="SAVE ALL", font=("ui-monospace", 8, "bold"), width=9, bg="#d9f44a", relief="flat", command=self.app._save_all_blocks).pack(side="left", padx=4)
        tk.Button(actions, text="FILES", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self.app._check_file_changes).pack(side="left", padx=4)
        tk.Button(actions, text="BENCH", font=("ui-monospace", 8, "bold"), width=8, bg="#fffdf7", relief="flat", command=self.app._toggle_bench_panel).pack(side="left", padx=4)
        tk.Button(actions, text="RESET", font=("ui-monospace", 8, "bold"), width=8, bg="#d9f44a", relief="flat", command=self.app._reset_document).pack(side="left", padx=4)

    def _bind_keys(self):
        self.app.root.bind("<Control-s>", self.app._save_now)
        self.app.root.bind_all("<<Copy>>", self._remember_clipboard_after_copy, add="+")
        self.app.root.bind_all("<Control-c>", self._remember_clipboard_after_copy, add="+")
        self.app.root.bind_all("<Control-Insert>", self._remember_clipboard_after_copy, add="+")

    def _remember_clipboard_after_copy(self, event=None):
        def remember():
            self.app._copied_text = text_from_tk_clipboard(self.app.root)
        try:
            self.app.root.after_idle(remember)
        except tk.TclError:
            pass

    def _on_close(self):
        for player in self.app.panel_state.audio_players.values():
            player.close()
        text = self.app._copied_text
        if text:
            current = text_from_tk_clipboard(self.app.root)
            if current == text:
                preserved = preserve_windows_unicode_clipboard(text)
                log_event("clipboard_preserved_on_close", preserved=preserved, characters=len(text))
        self.app.root.destroy()

    def _panel_press(self, panel):
        if self.app._panel_long_press_after:
            try:
                self.app.root.after_cancel(self.app._panel_long_press_after)
            except Exception:
                pass
        self.app._panel_press_panel = panel
        self.app._panel_long_press_after = self.app.root.after(
            self.app._PANEL_LONG_PRESS_MS,
            lambda: self._panel_long_press_fire(panel),
        )
        self.app._panel_click_after = self.app._panel_long_press_after

    def _panel_release(self, panel):
        if self.app._panel_long_press_after:
            try:
                self.app.root.after_cancel(self.app._panel_long_press_after)
            except Exception:
                pass
            self.app._panel_long_press_after = None
        if self.app._panel_press_panel == panel:
            self.app._panel_press_panel = None
            self._toggle_panel(panel)
        self.app._panel_click_after = None

    def _panel_leave(self, panel):
        if self.app._panel_long_press_after:
            try:
                self.app.root.after_cancel(self.app._panel_long_press_after)
            except Exception:
                pass
            self.app._panel_long_press_after = None
        self.app._panel_press_panel = None
        self.app._panel_click_after = None

    def _panel_long_press_fire(self, panel):
        self.app._panel_long_press_after = None
        self.app._panel_press_panel = None
        self.app.visible_panels = {panel}
        self.app._apply_panel_layout()
        self.app._on_panel_visibility_changed(panel)
        self.app._panel_click_after = None

    def _toggle_panel(self, panel):
        if panel in self.app.visible_panels:
            if len(self.app.visible_panels) == 1:
                return
            self.app.visible_panels.remove(panel)
        else:
            self.app.visible_panels.add(panel)
        self.app._apply_panel_layout()
        self.app._on_panel_visibility_changed(panel)
