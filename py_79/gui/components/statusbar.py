import tkinter as tk
from tkinter import ttk


class StatusBar:
    def __init__(self, app):
        self.app = app

    def build(self):
        self.app.statusbar = tk.Frame(self.app.root, height=28, bg="#171713")
        self.app.statusbar.pack(fill="x", side="bottom")
        self.app.statusbar.pack_propagate(False)
        self.app.doc_var = tk.StringVar(value="0 chars")
        self.app.block_var = tk.StringVar(value="0 blocks")
        self.app.message_var = tk.StringVar(value="0 messages")
        self.app.patch_var = tk.StringVar(value="0 patches")
        self.app.cursor_var = tk.StringVar(value="cursor 0")
        self.app.save_var = tk.StringVar(value="local")
        self.app.kv_status_var = tk.StringVar(value="")
        for _, var in [("DOC", self.app.doc_var), ("MSGS", self.app.message_var),
                       ("BLOCKS", self.app.block_var), ("PATCHES", self.app.patch_var)]:
            tk.Label(self.app.statusbar, textvariable=var, font=("ui-monospace", 8),
                     fg="#f4f2eb", bg="#171713").pack(side="left", padx=12)
        tk.Label(self.app.statusbar, textvariable=self.app.kv_status_var,
                 font=("ui-monospace", 8), fg="#9ad7b0",
                 bg="#171713").pack(side="left", padx=12)
        tk.Label(self.app.statusbar, textvariable=self.app.cursor_var,
                 font=("ui-monospace", 8), fg="#f4f2eb",
                 bg="#171713").pack(side="right", padx=12)
        tk.Label(self.app.statusbar, textvariable=self.app.save_var,
                 font=("ui-monospace", 8), fg="#f4f2eb",
                 bg="#171713").pack(side="right", padx=12)
