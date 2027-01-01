import tkinter as tk


class BaseCardView:
    def __init__(self, app):
        self.app = app

    @staticmethod
    def set_collapsed(widget, collapsed):
        if collapsed:
            widget.pack_forget()
        else:
            widget.pack(fill="both", expand=True)

    @staticmethod
    def safe_destroy(widget):
        if widget.winfo_exists():
            widget.destroy()
