import tkinter as tk
from tkinter import messagebox
from pathlib import Path
from typing import Any, Dict, List, Optional

from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.projection_manager import BlockNotFoundError, ProjectionManager
from src.projections import ProjectionError, ProjectionMergeConflict
from src.chatml_parser import parse as chatml_parse
from src.file_system_registry import FileSystemRegistry
from src.originals_store import OriginalsStore
from src.telemetry import log_event
from .runtime import BACKENDS
from .utils import derive_delta


class DocumentSync:
    def __init__(self, app):
        self.app = app

    def _switch_backend(self, kind: str):
        if kind == self.app.backend_kind.get():
            return
        try:
            for block_id in self.app.projections.projected_block_ids():
                self.app.projections.restore(block_id)
        except ProjectionMergeConflict as exc:
            self.app.save_var.set("switch blocked: resolve projection edit")
            messagebox.showerror("Cannot switch backend", str(exc), parent=self.app.root)
            return
        except (ProjectionError, BlockNotFoundError) as exc:
            self.app.save_var.set("switch blocked")
            messagebox.showerror("Cannot switch backend", str(exc), parent=self.app.root)
            return

        text = self.app.backend.text()
        self.app.backend_kind.set(kind)
        self.app.backend = BACKENDS[kind]()
        self.app.projections = self._new_projection_manager()
        self.app.explorer.backend = self.app.backend
        self.app.explorer.registry = self.app.projections.files
        self.app.stats_patches = 0
        for btn in getattr(self.app, '_backend_buttons', []):
            if getattr(btn, '_kind', None) == kind:
                btn.configure(bg="#171713", fg="white")
            else:
                btn.configure(bg="#ece9de", fg="#171713")
        self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
        self.app.known_values[self.app.source_text] = self.app.backend.text()
        self.app.before_states.pop(self.app.source_text, None)
        self.app._refresh_tree_from_backend(preserve_ids=False)
        self.app._render_messages()
        self.app._render_blocks()
        self.app._schedule_status()
        log_event("gui_backend_switched", backend=kind, document_chars=len(text))

    def _state_dir(self) -> Path:
        path = self.app.working_root / ".singletext"
        path.mkdir(parents=True, exist_ok=True)
        return path

    def _inline_image_cache_path(self) -> Path:
        return self._state_dir() / "inline-image-originals.json"

    def _new_projection_manager(self) -> ProjectionManager:
        state_dir = self._state_dir()
        return ProjectionManager(
            self.app.backend,
            working_root=self.app.working_root,
            originals=OriginalsStore(state_dir / "block-projection-originals.json"),
            file_registry=FileSystemRegistry(self.app.working_root, state_dir / "file-bindings.json"),
        )

    def _refresh_tree_from_backend(self, *, preserve_ids: bool = True):
        previous = self.app.tree if preserve_ids and hasattr(self.app, "tree") else None
        self.app.tree = chatml_parse(self.app.backend.text(), previous)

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

    def _process_block_input(self, area: tk.Text, block_id: str):
        if not area.winfo_exists():
            return
        self.app.tree = chatml_parse(self.app.backend.text(), self.app.tree)
        block = next((b for b in self.app.tree.get("blocks", []) if b.get("id") == block_id), None)
        if not block:
            return
        txt = area.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(area, None), self.app.known_values.get(area, ""), txt)
        self.app.known_values[area] = txt
        self.app._apply_edit(block.get("bodyStart", 0) + delta["start"], block.get("bodyStart", 0) + delta["end"], delta["inserted"], area)

    def _process_message_input(self, area: tk.Text, msg_id: str):
        if not area.winfo_exists():
            return
        self.app.tree = chatml_parse(self.app.backend.text(), self.app.tree)
        msg = next((m for m in self.app.tree.get("messages", []) if m.get("id") == msg_id), None)
        if not msg:
            return
        txt = area.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(area, None), self.app.known_values.get(area, ""), txt)
        self.app.known_values[area] = txt
        self.app._apply_edit(msg.get("bodyStart", 0) + delta["start"], msg.get("bodyStart", 0) + delta["end"], delta["inserted"], area)

    def _invalidate_inline_image_state_for_edit(self, start: int, end: int) -> None:
        for image in self.app.tree.get("images", []):
            image_start = int(image.get("start", -1))
            image_end = int(image.get("end", -1))
            if start <= image_end and end >= image_start:
                image_id = str(image.get("id", ""))
                self.app.inline_image_modes.pop(image_id, None)
                self.app.inline_image_originals.delete(image_id)

    def _apply_edit(self, start: int, end: int, inserted: str, origin):
        if start == end and not inserted:
            return
        self._invalidate_inline_image_state_for_edit(start, end)
        try:
            self.app.backend.apply_edit({"start": start, "end": end, "inserted": inserted})
        except Exception:
            return
        self.app.stats_patches += 1
        self._schedule_projections()
        self.app._schedule_status()
        self.app._schedule_save()

    def _set_text_without_scroll(self, widget: tk.Text, text: str):
        self.app._updating = True
        try:
            try:
                yv = widget.yview()
            except Exception:
                yv = (0.0, 1.0)
            widget.edit_modified(False)
            widget.delete("1.0", "end")
            widget.insert("1.0", text)
            try:
                widget.yview_moveto(yv[0])
            except Exception:
                pass
            widget.edit_modified(False)
            self.app.known_values[widget] = text
        finally:
            self.app._updating = False

    def _sync_label_var(self):
        try:
            self.app.backend_name_var.set(self.app.backend.name)
        except Exception:
            pass
        kind = self.app.backend_kind.get()
        for btn in getattr(self.app, '_backend_buttons', []):
            try:
                if getattr(btn, '_kind', None) == kind:
                    btn.configure(bg="#171713", fg="white")
                else:
                    btn.configure(bg="#ece9de", fg="#171713")
            except Exception:
                pass

    def _sync_blocks(self):
        try:
            if hasattr(self.app.backend, "pump"):
                try:
                    while self.app.backend.pump.depth:
                        self.app.backend.pump.drain()
                except Exception:
                    pass
            txt = self.app.backend.text()
            self.app.tree = chatml_parse(txt, getattr(self.app, 'tree', None))
            compat = []
            for b in self.app.tree.get("blocks", []):
                compat.append({"id": b.get("id", ""), "name": b.get("name") or b.get("title", ""), "title": b.get("title", ""), "body_start": b.get("bodyStart", 0), "body_end": b.get("bodyEnd", 0), "bodyStart": b.get("bodyStart", 0), "bodyEnd": b.get("bodyEnd", 0)})
            self.app.blocks = compat
        except Exception:
            try:
                raw = list(self.app.backend.scan())
                blks = []
                for bb in raw:
                    if isinstance(bb, dict):
                        blks.append(bb)
                    else:
                        blks.append({"id": getattr(bb, "id", ""), "name": getattr(bb, "name", ""), "body_start": getattr(bb, "body_start", 0), "body_end": getattr(bb, "body_end", 0), "bodyStart": getattr(bb, "body_start", 0), "bodyEnd": getattr(bb, "body_end", 0)})
                self.app.blocks = blks
            except Exception:
                self.app.blocks = []

    def _schedule_projections(self, delay: int = 0):
        if self.app.proj_after:
            self.app.root.after_cancel(self.app.proj_after)
        self.app.proj_after = self.app.root.after(delay, self._flush_projections)

    def _flush_projections(self):
        self.app.proj_after = None
        if hasattr(self.app.backend, "pump"):
            try:
                while self.app.backend.pump.depth:
                    self.app.backend.pump.drain()
            except Exception:
                pass
        text = self.app.backend.text()
        if self.app.root.focus_get() is not self.app.source_text:
            cur = self.app.source_text.get("1.0", "end-1c")
            if cur != text:
                self._set_text_without_scroll(self.app.source_text, text)

        self.app.tree = chatml_parse(text, self.app.tree)

        if self.app.explorer.reconcile(self.app.tree):
            self.app._explorer_refresh_modes()

        self.app._sync_message_cards(text)

        cur_block_ids = [b.get("id") for b in self.app.tree.get("blocks", [])]
        cur_image_ids = [image.get("id") for image in self.app.tree.get("images", [])]
        cur_audio_ids = [audio.get("id") for audio in self.app.tree.get("audios", [])]
        if cur_audio_ids != self.app._prev_audio_ids:
            self.app._render_blocks()
            return
        if cur_block_ids != self.app._prev_block_ids or cur_image_ids != self.app._prev_image_ids:
            if not self.app._sync_block_card_order(cur_block_ids, cur_image_ids):
                self.app._render_blocks()
        if cur_block_ids == self.app._prev_block_ids and cur_image_ids == self.app._prev_image_ids:
            for block in self.app.tree.get("blocks", []):
                view = self.app.block_views.get(block.get("id"))
                if not view:
                    continue
                try:
                    view["title"].config(text=self.app._block_header_label(block))
                    view["range"].config(text=f'{block.get("bodyStart", 0)}:{block.get("bodyEnd", 0)}')
                except Exception:
                    pass
                area = view["area"]
                if self.app.root.focus_get() is area:
                    continue
                body = text[block.get("bodyStart", 0):block.get("bodyEnd", 0)]
                if area.get("1.0", "end-1c") != body:
                    self._set_text_without_scroll(area, body)
            for image in self.app.tree.get("images", []):
                self.app._update_inline_image_card(image, text)

    def _on_block_key(self, block, area):
        if not area.winfo_exists():
            return
        self.app.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_message_key(self, msg, area):
        if not area.winfo_exists():
            return
        self.app.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_message_modified(self, msg, area):
        if self.app._updating:
            return
        if not area.edit_modified():
            return
        area.edit_modified(False)
        self._process_message_input(area, msg.get("id"))
