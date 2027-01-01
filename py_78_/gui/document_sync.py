import tkinter as tk
from tkinter import messagebox
from pathlib import Path
from typing import Any

from src.projection_manager import BlockNotFoundError, ProjectionManager
from src.projections import ProjectionError, ProjectionMergeConflict
from src.chatml_parser import parse as chatml_parse
from src.file_system_registry import FileSystemRegistry
from src.originals_store import OriginalsStore
from src.telemetry import log_event
from .runtime import BACKENDS
from .utils import auto_size_text_area, derive_delta


class DocumentSync:
    """Synchronize GUI views against the document authority.

    v60 keeps the backend/document as the authority and treats ChatML,
    messages, blocks, and explorer as projections.  Hidden panels are not
    reconciled on every edit; they are refreshed on demand when shown.
    """

    def __init__(self, app):
        self.app = app

    # ── backend/document setup ─────────────────────────────────────────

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
        self.app.backend.reset(text)
        self.app.projections = self._new_projection_manager()
        self.app.explorer.backend = self.app.backend
        self.app.explorer.registry = self.app.projections.files
        self.app.stats_patches = 0
        self._sync_label_var()
        self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
        self.app.known_values[self.app.source_text] = self.app.backend.text()
        self.app.before_states.pop(self.app.source_text, None)
        self.app._refresh_tree_from_backend(preserve_ids=False)
        self._refresh_visible_views(force_messages=True, force_blocks=True, force_explorer=True)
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
        if hasattr(self.app.backend, "tree"):
            try:
                self.app.tree = self.app.backend.tree()
                return
            except Exception:
                pass
        previous = self.app.tree if preserve_ids and hasattr(self.app, "tree") else None
        self.app.tree = chatml_parse(self.app.backend.text(), previous)

    # ── editor events ──────────────────────────────────────────────────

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
        auto_size_text_area(area, min_lines=3)
        txt = area.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(area, None), self.app.known_values.get(area, ""), txt)
        self.app.known_values[area] = txt
        if delta["start"] == delta["end"] and not delta["inserted"]:
            return
        if hasattr(self.app.backend, "edit_block_body"):
            try:
                self.app.backend.edit_block_body(block_id, delta["start"], delta["end"], delta["inserted"])
                # If this block is the included settings chunk, keep the
                # on-disk file + editor state in sync.
                try:
                    self.app._refresh_tree_from_backend()
                    block = next((b for b in self.app.tree.get("blocks", []) if b.get("id") == block_id), None)
                    if block and block.get("name"):
                        body = self.app.backend.text()[int(block["bodyStart"]):int(block["bodyEnd"])]
                        self.app._settings_sync_from_block(block.get("name"), body)
                except Exception:
                    pass
                self._after_document_edit(area, delay=160)
                return
            except Exception:
                pass
        self.app._refresh_tree_from_backend()
        block = next((b for b in self.app.tree.get("blocks", []) if b.get("id") == block_id), None)
        if not block:
            return
        self.app._apply_edit(block.get("bodyStart", 0) + delta["start"], block.get("bodyStart", 0) + delta["end"], delta["inserted"], area)

    def _process_message_input(self, area: tk.Text, msg_id: str):
        if not area.winfo_exists():
            return
        auto_size_text_area(area, min_lines=2)
        txt = area.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(area, None), self.app.known_values.get(area, ""), txt)
        self.app.known_values[area] = txt
        if delta["start"] == delta["end"] and not delta["inserted"]:
            return
        if hasattr(self.app.backend, "edit_message_content"):
            try:
                self.app.backend.edit_message_content(msg_id, delta["start"], delta["end"], delta["inserted"])
                self._after_document_edit(area, delay=160)
                return
            except Exception:
                pass
        self.app._refresh_tree_from_backend()
        msg = next((m for m in self.app.tree.get("messages", []) if m.get("id") == msg_id), None)
        if not msg:
            return
        self.app._apply_edit(msg.get("bodyStart", 0) + delta["start"], msg.get("bodyStart", 0) + delta["end"], delta["inserted"], area)

    def _invalidate_inline_image_state_for_edit(self, start: int, end: int) -> None:
        for image in getattr(self.app, "tree", {}).get("images", []):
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
        self._after_document_edit(origin)

    def _after_document_edit(self, origin, *, delay: int = 120) -> None:
        self.app.stats_patches += 1
        if self._needs_projection_sync(origin):
            self._schedule_projections(delay)
        self.app._schedule_status(delay=delay)
        self.app._schedule_save()

    def _origin_panel(self, origin) -> str | None:
        if origin is getattr(self.app, "source_text", None):
            return "source"
        for view in self.app.message_views.values():
            if origin is view.get("area"):
                return "messages"
        for view in self.app.block_views.values():
            if origin is view.get("area"):
                return "blocks"
        return None

    def _needs_projection_sync(self, origin) -> bool:
        panel = self._origin_panel(origin)
        visible = self.app.visible_panels
        if "source" in visible and panel != "source":
            return True
        if "messages" in visible and panel != "messages":
            return True
        if "blocks" in visible and panel != "blocks":
            return True
        if "explorer" in visible:
            return True
        return False

    # ── widget helpers ─────────────────────────────────────────────────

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
            auto_size_text_area(widget)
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

    # ── scheduled projection refresh ───────────────────────────────────

    def _sync_blocks(self):
        try:
            self._drain_backend()
            self.app._refresh_tree_from_backend()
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

    def _on_panel_visibility_changed(self, panel: str | None = None) -> None:
        self._schedule_projections(0)

    def _drain_backend(self) -> None:
        if hasattr(self.app.backend, "pump"):
            try:
                while self.app.backend.pump.depth:
                    self.app.backend.pump.drain()
            except Exception:
                pass

    def _flush_projections(self):
        self.app.proj_after = None
        self._drain_backend()
        text = self.app.backend.text()

        if "source" in self.app.visible_panels and self.app.root.focus_get() is not self.app.source_text:
            cur = self.app.source_text.get("1.0", "end-1c")
            if cur != text:
                self._set_text_without_scroll(self.app.source_text, text)

        needs_tree = any(panel in self.app.visible_panels for panel in ("messages", "blocks", "explorer"))
        if not needs_tree:
            return

        self.app._refresh_tree_from_backend()
        self._refresh_visible_views(text=text)

    def _refresh_visible_views(
        self,
        *,
        text: str | None = None,
        force_messages: bool = False,
        force_blocks: bool = False,
        force_explorer: bool = False,
    ) -> None:
        if text is None:
            text = self.app.backend.text()

        if (force_explorer or "explorer" in self.app.visible_panels) and hasattr(self.app, "explorer"):
            if self.app.explorer.reconcile(self.app.tree):
                self.app._explorer_refresh_modes()
            elif "explorer" in self.app.visible_panels:
                self.app._explorer_refresh_modes()

        if force_messages or "messages" in self.app.visible_panels:
            self.app._sync_message_cards(text)

        if force_blocks or "blocks" in self.app.visible_panels:
            self._sync_block_cards(text, force=force_blocks)

    def _sync_block_cards(self, text: str, *, force: bool = False) -> None:
        cur_block_ids = [b.get("id") for b in self.app.tree.get("blocks", [])]
        cur_image_ids = [image.get("id") for image in self.app.tree.get("images", [])]
        cur_audio_ids = [audio.get("id") for audio in self.app.tree.get("audios", [])]
        cur_file_ids = [file.get("id") for file in self.app.tree.get("files", [])]
        prev_file_ids = getattr(self.app, "_prev_file_ids", [])
        if force or cur_audio_ids != self.app._prev_audio_ids or cur_file_ids != prev_file_ids:
            self.app._render_blocks()
            return
        if cur_block_ids != self.app._prev_block_ids or cur_image_ids != self.app._prev_image_ids:
            if not self.app._sync_block_card_order(cur_block_ids, cur_image_ids):
                self.app._render_blocks()
                return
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
                    auto_size_text_area(area, min_lines=3)
                    continue
                body = text[block.get("bodyStart", 0):block.get("bodyEnd", 0)]
                if area.get("1.0", "end-1c") != body:
                    self._set_text_without_scroll(area, body)
                    auto_size_text_area(area, min_lines=3)
                else:
                    auto_size_text_area(area, min_lines=3)
            for image in self.app.tree.get("images", []):
                self.app._update_inline_image_card(image, text)

    # ── key/modification aliases used by panels ────────────────────────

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
