import tkinter as tk

from ..utils import derive_delta


class SourceEditor:
    def __init__(self, app):
        self.app = app

    def _build_source_editor(self, pane):
        self.app.source_info_var = tk.StringVar(value="0 chars")
        tk.Label(pane, textvariable=self.app.source_info_var, font=("ui-monospace", 8), fg="#77776d", bg="#fffdf7", anchor="w").pack(fill="x", padx=12)
        self.app.source_text = tk.Text(pane, wrap="none", font=("SFMono-Regular", 12), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8, undo=True)
        self.app.source_text.pack(fill="both", expand=True, padx=1, pady=1)
        self.app.known_values[self.app.source_text] = ""
        self.app.source_text.bind("<<Modified>>", self._on_source_modified)
        self.app.source_text.bind("<Key>", self._on_source_key, add="+")

    def _on_source_key(self, event):
        self.app.before_states[self.app.source_text] = {"value": self.app.source_text.get("1.0", "end-1c")}

    def _on_source_modified(self, event=None):
        if self.app._updating:
            return
        if not self.app.source_text.edit_modified():
            return
        self.app.source_text.edit_modified(False)
        new = self.app.source_text.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(self.app.source_text, None), self.app.known_values.get(self.app.source_text, ""), new)
        self.app.known_values[self.app.source_text] = new
        self.app._apply_edit(delta["start"], delta["end"], delta["inserted"], self.app.source_text)
