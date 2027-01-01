import base64
import hashlib
import io
import tkinter as tk
from threading import Thread
from typing import Any, Dict, List, Optional

try:
    from PIL import Image, ImageTk
except ImportError:
    Image = None
    ImageTk = None

from src.projections import Base64Projection, ProjectionError
from src.file_blocks import is_binary_file
from src.telemetry import log_event
from ...utils import derive_delta


class ImageCards:
    def __init__(self, app):
        self.app = app

    def _image_by_id(self, image_id: str) -> Optional[Dict[str, Any]]:
        return next((image for image in self.app.tree.get("images", []) if image.get("id") == image_id), None)

    def _inline_image_source(self, image: Dict[str, Any]) -> str:
        text = self.app.backend.text()
        return text[int(image.get("start", 0)):int(image.get("end", 0))]

    def _inline_image_mode(self, image_id: str) -> str:
        return self.app.inline_image_modes.get(image_id, "preview")

    @staticmethod
    def _source_digest(source: str) -> str:
        return hashlib.sha256(source.encode("utf-8")).hexdigest()

    def _inline_original_entry(self, image_id: str, source: str, start: int):
        entry = self.app.inline_image_originals.get(image_id)
        digest = self._source_digest(source)
        if entry is not None:
            expected = entry.metadata.get("represented_sha256")
            nearby_edited_base64 = (
                source.lstrip().startswith("data:image/")
                and entry.metadata.get("mode") == "base64"
                and abs(int(entry.metadata.get("anchor_start", -10**9)) - start) <= 512
            )
            if expected == digest or nearby_edited_base64:
                return entry
        digest = self._source_digest(source)
        matching = [
            item for item in self.app.inline_image_originals.snapshot().values()
            if item.metadata.get("represented_sha256") == digest
        ]
        if not matching:
            matching = [
                item for item in self.app.inline_image_originals.snapshot().values()
                if item.metadata.get("mode") == "base64"
                and abs(int(item.metadata.get("anchor_start", -10**9)) - start) <= 512
            ]
        if len(matching) != 1:
            return None
        entry = matching[0]
        self.app.inline_image_originals.set(image_id, entry.full_text, metadata=dict(entry.metadata))
        if entry.block_id != image_id:
            self.app.inline_image_originals.delete(entry.block_id)
        self.app.inline_image_modes[image_id] = "base64"
        return self.app.inline_image_originals.get(image_id)

    def _preview_photo(self, payload: bytes):
        if Image is not None and ImageTk is not None:
            image = Image.open(io.BytesIO(payload))
            image.load()
            image.thumbnail((360, 220))
            return ImageTk.PhotoImage(image)
        return tk.PhotoImage(data=base64.b64encode(payload).decode("ascii"))

    def _queue_remote_image_fetch(self, image_id: str, source: str, status: tk.Label) -> bool:
        if not source.lower().startswith(("http://", "https://")):
            return False
        if self.app.projections.images.has_remote_cache(source):
            return False
        error = getattr(self.app, "_remote_image_errors", {}).get(source)
        if error:
            status.config(text=f"Remote image unavailable: {error}  (click PREVIEW to retry)", image="")
            return True
        if source in self.app._remote_image_fetches:
            status.config(text="Fetching remote image…", image="")
            return True
        self.app._remote_image_fetches.add(source)
        status.config(text="Fetching remote image…", image="")

        def worker() -> None:
            error_text = ""
            try:
                self.app.projections.images.read(source)
            except Exception as exc:
                error_text = str(exc)

            def finish() -> None:
                self.app._remote_image_fetches.discard(source)
                if error_text:
                    if not hasattr(self.app, "_remote_image_errors"):
                        self.app._remote_image_errors = {}
                    self.app._remote_image_errors[source] = error_text
                image = self._image_by_id(image_id)
                if image is not None and self._inline_image_source(image) == source:
                    self._update_inline_image_card(image, self.app.backend.text())
            try:
                self.app.root.after(0, finish)
            except tk.TclError:
                pass

        Thread(target=worker, daemon=True, name="image-fetch").start()
        return True

    def _render_inline_image_card(self, index: int, image: Dict[str, Any]) -> None:
        image_id = str(image.get("id", ""))
        row = tk.Frame(self.app.blocks_inner, bg="#eef7ff", highlightbackground="#78a6c8", highlightthickness=1)
        row.pack(fill="x", pady=4, padx=2)
        heading = tk.Frame(row, bg="#eef7ff", height=30)
        heading.pack(fill="x")
        heading.pack_propagate(False)
        tk.Label(heading, text=f"IMG {index + 1:02d}", font=("ui-monospace", 8, "bold"), fg="#185b88", bg="#eef7ff").pack(side="left", padx=6)
        title = tk.Label(heading, text="", font=("ui-monospace", 8, "bold"), bg="#eef7ff", anchor="w")
        title.pack(side="left", fill="x", expand=True, padx=4)
        for label, mode in (("STATS", "stats"), ("RESTORE", "full"), ("BASE64", "base64"), ("PREVIEW", "preview")):
            tk.Button(
                heading, text=label, width=7, font=("ui-monospace", 7, "bold"), bg="#d9ecf8", relief="flat",
                command=lambda i=image_id, m=mode: self._apply_inline_image_mode(i, m),
            ).pack(side="right", padx=1)
        area = tk.Text(row, wrap="none", height=3, font=("SFMono-Regular", 10), bg="#fffdf7", fg="#171713", insertbackground="#185b88", padx=10, pady=5)
        area.pack(fill="both", expand=True, padx=1)
        source = self._inline_image_source(image)
        area.insert("1.0", source)
        self.app.known_values[area] = source
        area.bind("<Key>", lambda e, i=image_id, a=area: self._on_inline_image_key(i, a), add="+")
        area.bind("<<Modified>>", lambda e, i=image_id, a=area: self._on_inline_image_modified(i, a), add="+")
        status = tk.Label(row, text="", font=("ui-monospace", 8), fg="#486270", bg="#eef7ff", anchor="w", justify="left")
        status.pack(fill="x", padx=10, pady=(0, 5))
        self.app.image_views[image_id] = {"row": row, "area": area, "title": title, "status": status}
        self._update_inline_image_card(image, self.app.backend.text())

    def _update_inline_image_card(self, image: Dict[str, Any], text: str) -> None:
        image_id = str(image.get("id", ""))
        view = self.app.image_views.get(image_id)
        if not view:
            return
        source = text[int(image.get("start", 0)):int(image.get("end", 0))]
        mode = self._inline_image_mode(image_id)
        view["title"].config(text=f"{str(image.get('kind', 'image')).upper()}  •  {mode.upper()}")
        area = view["area"]
        if self.app.root.focus_get() is not area and area.get("1.0", "end-1c") != source:
            self.app._set_text_without_scroll(area, source)
        if self._queue_remote_image_fetch(image_id, source, view["status"]):
            return
        try:
            info = self.app.projections.images.inspect(source)
            dimensions = "unknown" if info.width is None or info.height is None else f"{info.width}x{info.height}"
            message = f"{info.mime_type}  {dimensions}  {info.size_bytes:,} bytes  blake2b:{info.blake2b_16}"
            if mode == "stats":
                view["status"].config(text=f"STATS  {message}", image="")
                return
            _, payload = self.app.projections.images.read(source)
            photo = self._preview_photo(payload)
            view["status"].config(text=message, image=photo, compound="left", padx=6)
            view["status"].image = photo
        except Exception as exc:
            view["status"].config(text=f"Image pending/unavailable: {exc}", image="")

    def _on_inline_image_key(self, image_id: str, area: tk.Text) -> None:
        if area.winfo_exists():
            self.app.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_inline_image_modified(self, image_id: str, area: tk.Text) -> None:
        if self.app._updating or not area.winfo_exists() or not area.edit_modified():
            return
        area.edit_modified(False)
        image = self._image_by_id(image_id)
        if image is None:
            return
        current = area.get("1.0", "end-1c")
        delta = derive_delta(self.app.before_states.pop(area, None), self.app.known_values.get(area, ""), current)
        self.app.known_values[area] = current
        self.app._apply_edit(int(image["start"]) + delta["start"], int(image["start"]) + delta["end"], delta["inserted"], area)

    def _apply_inline_image_mode(self, image_id: str, mode: str) -> None:
        image = self._image_by_id(image_id)
        if image is None:
            return
        source = self._inline_image_source(image)
        containing_block = self.app._backend_block_containing_range(int(image["start"]), int(image["end"]))
        whole_block_image = bool(
            containing_block
            and int(containing_block.body_start) == int(image["start"])
            and int(containing_block.body_end) == int(image["end"])
        )
        try:
            if whole_block_image and mode == "base64":
                self.app.projections.apply(str(containing_block.id), ProjectionType.BASE64)
                self.app._refresh_after_projection()
                return
            if whole_block_image and mode == "full" and self.app.projections.state(str(containing_block.id)):
                self.app.projections.restore(str(containing_block.id))
                self.app._refresh_after_projection()
                return
            if mode == "base64":
                entry = self._inline_original_entry(image_id, source, int(image["start"]))
                original = entry.full_text if entry else source
                replacement = self.app.projections.images.to_data_url(original)
                self.app.inline_image_originals.set(
                    image_id,
                    original,
                    metadata={
                        "mode": "base64",
                        "anchor_start": int(image["start"]),
                        "represented_sha256": self._source_digest(replacement),
                    },
                )
                self.app.backend.apply_edit({"start": int(image["start"]), "end": int(image["end"]), "inserted": replacement})
                self.app.inline_image_modes[image_id] = "base64"
                log_event("inline_image_base64_applied", image_id=image_id, source_chars=len(original), represented_chars=len(replacement))
                self.app._refresh_after_projection()
                return
            if mode == "full":
                entry = self._inline_original_entry(image_id, source, int(image["start"]))
                if entry is None:
                    messagebox.showinfo(
                        "Restore image source",
                        "No cached path or URL is available for this Base64 value. "
                        "It may have been created before this editor session.",
                        parent=self.app.root,
                    )
                    return
                replacement = Base64Projection(self.app.projections.images).merge_edits(source, entry.full_text)
                self.app.backend.apply_edit({"start": int(image["start"]), "end": int(image["end"]), "inserted": replacement})
                self.app.inline_image_originals.delete(image_id)
                self.app.inline_image_modes.pop(image_id, None)
                log_event("inline_image_source_restored", image_id=image_id, restored_chars=len(replacement))
                self.app._refresh_after_projection()
                return
            if mode == "preview":
                self.app._remote_image_errors.pop(source, None)
            self.app.inline_image_modes[image_id] = mode
            self.app._render_blocks()
        except (ProjectionError, ValueError) as exc:
            messagebox.showerror("Image editor", str(exc), parent=self.app.root)
