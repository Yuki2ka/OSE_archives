"""KV-cache highlighting for the ChatML source panel.

Paints the source editor to show how much of the prompt a server could reuse
from its KV cache: green up to the first divergence from the text as it stood
at the last inference, pink from there on.

Unlike the browser port, Tk's ``Text`` widget tags sub-ranges natively, so no
underlay widget is needed -- but tag indices are ``LINE.COLUMN``, not flat
character offsets, so every boundary has to be converted.  ``"1.{offset}"``
looks right and silently clamps to the end of line 1; ``"1.0 + {n} chars"`` is
the correct form.

Only the source panel is highlighted.  Message and block cards are left alone
so this never fights Markdown or code highlighting in those views.
"""

from __future__ import annotations

import tkinter as tk

from src.kv_cache_tracker import KvCacheTracker

# Background tints, not foreground colours, so text contrast is unaffected.
KV_GREEN = "#dff3e6"
KV_PINK = "#ffe4dc"


class KvHighlight:
    def __init__(self, app):
        self.app = app
        self.tracker = KvCacheTracker()
        app.kv_tracker = self.tracker
        self._tagged_widget: tk.Text | None = None

    # ── setup ───────────────────────────────────────────────────────────

    def _configure_kv_tags(self, widget: tk.Text) -> None:
        """Register the two tags on the source widget (idempotent)."""
        widget.tag_configure("kv_valid", background=KV_GREEN)
        widget.tag_configure("kv_invalid", background=KV_PINK)
        # Selection must stay visible on top of either tint.
        widget.tag_raise("sel")
        self._tagged_widget = widget

    # ── public actions ──────────────────────────────────────────────────

    def _kv_mark_inferred(self, reason: str = "imagined KV cache") -> None:
        """Snapshot the current text as fully cached.

        Called from exactly two places -- a finished LLM reply and the
        IMAGINE KV CACHED button -- so the button exercises the production path
        rather than a parallel mock.
        """
        chars = self.tracker.mark_inferred(self.app.backend.text())
        self._render_kv_highlight()
        self.app.save_var.set(f"{reason}: {chars} chars marked cached")

    def _kv_clear(self) -> None:
        self.tracker.clear()
        self._render_kv_highlight()

    # ── rendering ───────────────────────────────────────────────────────

    def _render_kv_highlight(self) -> None:
        widget = getattr(self.app, "source_text", None)
        if widget is None:
            return
        try:
            if not widget.winfo_exists():
                return
        except tk.TclError:
            return

        if self._tagged_widget is not widget:
            self._configure_kv_tags(widget)

        kv_var = getattr(self.app, "kv_status_var", None)

        try:
            widget.tag_remove("kv_valid", "1.0", "end")
            widget.tag_remove("kv_invalid", "1.0", "end")
        except tk.TclError:
            return

        # Painting a hidden panel is wasted work; it is repainted on reopen.
        # The tags are cleared first so nothing stale is left behind on a
        # widget that may become visible again later.
        if "source" not in self.app.visible_panels:
            if kv_var is not None:
                kv_var.set("")
            return

        text = self.app.backend.text()
        view = self.tracker.boundary(text, getattr(self.app.backend, "revision", None))

        if view is None:
            if kv_var is not None:
                kv_var.set("")
            return

        # Flat character offsets must be converted; a bare "1.{n}" index would
        # resolve against line 1 only and clamp at its end.
        try:
            if view.green_end > 0:
                widget.tag_add("kv_valid", "1.0", f"1.0 + {view.green_end} chars")
            if view.green_end < len(text):
                widget.tag_add("kv_invalid", f"1.0 + {view.green_end} chars", "end-1c")
        except tk.TclError:
            return

        if kv_var is not None:
            percent = round(view.reusable * 100)
            kv_var.set(f"kv {view.green_end}/{view.current_length} ({percent}%)")
