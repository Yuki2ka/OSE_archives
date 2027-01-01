import tkinter as tk
from tkinter import messagebox


class StatusController:
    def __init__(self, app):
        self.app = app

    def _schedule_status(self, delay: int = 0):
        if self.app.status_after:
            self.app.root.after_cancel(self.app.status_after)
        self.app.status_after = self.app.root.after(delay, self._flush_status)

    def _flush_status(self):
        self.app.status_after = None
        text = self.app.backend.text()
        self.app.doc_var.set(f"{len(text)} chars")
        self.app.source_info_var.set(f"{len(text)} chars")
        try:
            self.app.message_info_var.set(f"{len(self.app.tree.get('messages', []))} items")
            self.app.block_info_var.set(f"{len(self.app.tree.get('blocks', []))} items")
            self.app.message_var.set(f"{len(self.app.tree.get('messages', []))} messages")
            self.app.block_var.set(f"{len(self.app.tree.get('blocks', []))} blocks")
        except Exception:
            pass
        self.app.patch_var.set(f"{self.app.stats_patches} patches")
        # The KV boundary is derived from the current text, so it is repainted
        # on the same debounced tick that refreshes the counters.
        try:
            self.app._render_kv_highlight()
        except Exception:
            pass

    def _schedule_save(self):
        if self.app.save_after:
            self.app.root.after_cancel(self.app.save_after)
        self.app.save_var.set("modified")
        self.app.save_after = self.app.root.after(1200, self._save_now)

    def _save_now(self, event=None):
        self.app.save_var.set("saved local")

    def _reset_document(self):
        self.app.backend.reset(self.app.SAMPLE)
        # A fresh document has nothing cached on the server.
        self.app._kv_clear()
        self.app.projections = self.app._new_projection_manager()
        self.app.explorer.backend = self.app.backend
        self.app.explorer.registry = self.app.projections.files
        self.app.explorer.store.clear()
        self.app.active_message_id = None
        self.app.stats_patches = 0
        self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
        self.app.known_values[self.app.source_text] = self.app.backend.text()
        self.app.before_states.pop(self.app.source_text, None)
        self.app.inline_image_modes.clear()
        self.app._refresh_tree_from_backend(preserve_ids=False)
        self.app._render_messages()
        self.app._render_blocks()
        self._schedule_status()
