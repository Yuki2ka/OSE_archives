import os
import subprocess
import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk, ttk
from pathlib import Path
from typing import Any, Dict, List, Optional

from src.projection_manager import BlockNotFoundError, ProjectionManager
from src.projections import Base64Projection, ProjectionError, ProjectionMergeConflict, ProjectionType
from src.originals_store import OriginalsStore
from src.explorer_engine import ExplorerEngine
from src.telemetry import log_event
from src.file_blocks import build_chunk, file_ext, lang_for_ext, read_file_normalized
from ..utils import block_card_label, auto_size_text_area


class BlockPanel:
    def __init__(self, app):
        self.app = app

    def _sync_block_card_order(self, block_ids: List[str], image_ids: List[str]) -> bool:
        if (set(block_ids) != set(self.app._prev_block_ids)
                or len(block_ids) != len(self.app._prev_block_ids)
                or set(image_ids) != set(self.app._prev_image_ids)
                or len(image_ids) != len(self.app._prev_image_ids)):
            return False
        try:
            for block_id in block_ids:
                view = self.app.block_views[block_id]
                view["row"].pack_forget()
                view["row"].pack(fill="x", pady=2, padx=2)
        except (KeyError, tk.TclError):
            return False
        self.app._prev_block_ids = block_ids
        self.app._prev_image_ids = image_ids
        return True

    def _render_blocks(self):
        try:
            y_frac = self.app.blocks_canvas.yview()[0]
        except Exception:
            y_frac = 0.0

        for player in self.app.audio_players.values():
            player.close()
        self.app.audio_players.clear()
        self.app.audio_views.clear()
        for child in list(self.app.blocks_inner.children.values()):
            child.destroy()
        self.app.block_views.clear()
        self.app.image_views.clear()
        blocks = self.app.tree.get("blocks", [])
        images = self.app.tree.get("images", [])
        audios = self.app.tree.get("audios", [])
        files = self.app.tree.get("files", [])
        settings_editor = getattr(self.app, "settings_editor", None)
        # The settings card is STABLE: shown while the editor is open,
        # never hidden/swapped by attach state. The parsed block for the same
        # file is skipped below so there is never a second card.
        settings_card = settings_editor is not None
        settings_display = self.app._settings_display_path() if settings_card else None
        if not blocks and not images and not audios and not files and not settings_card:
            self.app._prev_block_ids = []
            self.app._prev_image_ids = []
            self.app._prev_file_ids = []
            lbl = tk.Label(self.app.blocks_inner, text="No Markdown code fences or image references\ninside the document.", fg="#77776d", bg="#f4f2eb", font=("ui-monospace", 10), justify="center")
            lbl.pack(pady=40)
            return
        # Editor-only settings block (a model/config file opened from the
        # explorer): rendered in the blocks list like any other block, with an
        # include checkbox in the caption. The ChatML document is untouched
        # unless include is enabled.
        if settings_card:
            self._render_settings_block(settings_editor)
        for idx, block in enumerate(blocks):
            # Skip the parsed duplicate of the open settings file: the stable
            # settings card above is its editor (no second card, no swap).
            if settings_display and block.get("name") == settings_display:
                continue
            row = tk.Frame(self.app.blocks_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32)
            heading.pack(fill="x")
            heading.pack_propagate(False)
            card_id = block.get("id")
            num = tk.Label(heading, text=str(idx + 1).zfill(2), font=("ui-monospace", 9, "bold"), fg="#ff5b35", bg="#f4f2eb", cursor="hand2")
            num.pack(side="left", padx=6)
            num.bind("<Button-1>", lambda e, bid=card_id: self.app._toggle_card_collapse("blocks", bid))
            title = tk.Label(heading, text=self._block_header_label(block), font=("ui-monospace", 10, "bold"), bg="#f4f2eb", anchor="w")
            title.pack(side="left", fill="x", expand=True, padx=6)
            # Include checkbox for file-chunk blocks: linked (checked) = the
            # file's content is in the message; unchecking detaches/removes it.
            is_file_chunk = bool(block.get("name")) and not block.get("unnamed") \
                and not block.get("name", "").lstrip().startswith(("```", "~~~"))
            if is_file_chunk:
                bname = block.get("name", "")
                bmid = block.get("messageId", "")
                linked = False
                try:
                    linked = self.app.explorer.mode_for(bname, bmid) not in ("", MODE_NONE)
                except Exception:
                    pass
                include_var = tk.BooleanVar(value=bool(linked))
                tk.Checkbutton(heading, text="in", variable=include_var,
                               command=lambda b=block, mv=include_var: self.app._toggle_block_include(b.get("name", ""), b.get("messageId", "")),
                               bg="#f4f2eb", font=("ui-monospace", 8), activebackground="#f4f2eb").pack(side="right", padx=1)
            range_lbl = tk.Label(heading, text=f'{block.get("bodyStart", 0)}:{block.get("bodyEnd", 0)}', font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=5)
            tk.Button(heading, text="SYNC", width=5, font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda b=block: self._sync_block_file(b)).pack(side="right", padx=1)
            tk.Button(heading, text="LINK", width=5, font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda b=block: self._link_block_dialog(b)).pack(side="right", padx=1)
            backend_id = self._backend_block_id_for_card(block)
            active = self.app.projections.state(backend_id) if backend_id else None
            projection_var = tk.StringVar(value=active.projection_type.value if active else ProjectionType.FULL.value)
            projection_picker = ttk.Combobox(
                heading,
                textvariable=projection_var,
                values=[kind.value for kind in ProjectionType],
                state="readonly",
                width=10,
                font=("ui-monospace", 8),
            )
            projection_picker.pack(side="right", padx=3)
            projection_picker.bind("<<ComboboxSelected>>", lambda e, b=block, v=projection_var: self._on_projection_selected(b, v))
            area = tk.Text(row, wrap="none", height=3, font=("SFMono-Regular", 12), bg="#f4f2eb", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            if not self.app._card_collapsed("blocks", card_id):
                if idx == len(blocks) - 1:
                    area.pack(fill="both", expand=True)
                else:
                    area.pack(fill="both")
            body = self.app.backend.text()[block.get("bodyStart", 0):block.get("bodyEnd", 0)]
            area.insert("1.0", body)
            auto_size_text_area(area, min_lines=3)
            self.app.known_values[area] = body
            area.bind("<Key>", lambda e, b=block, a=area: self._on_block_key(b, a), add="+")
            area.bind("<<Modified>>", lambda e, b=block, a=area: self._on_block_modified(b, a), add="+")
            if active and active.projection_type is ProjectionType.PREVIEW:
                self._render_image_preview(row, block)
            self.app.block_views[block.get("id")] = {
                "row": row, "area": area, "title": title, "range": range_lbl,
                "projection": projection_var,
            }
        for index, image in enumerate(images):
            self.app._render_inline_image_card(index, image)
        for index, audio in enumerate(audios):
            self.app._render_inline_audio_card(index, audio)
        for index, file_ref in enumerate(files):
            self._render_file_reference_card(index, file_ref)
        self.app._prev_audio_ids = [audio.get("id") for audio in audios]
        self.app._prev_file_ids = [file_ref.get("id") for file_ref in files]
        self.app._prev_block_ids = [b.get("id") for b in blocks]
        self.app._prev_image_ids = [image.get("id") for image in images]
        try:
            self.app.force_auto_size_text_areas()
        except Exception:
            pass

        try:
            self.app.blocks_canvas.configure(scrollregion=self.app.blocks_canvas.bbox("all"))
            self.app.blocks_canvas.yview_moveto(y_frac)
        except Exception:
            pass


    def _render_settings_block(self, state: Dict[str, Any]) -> None:
        """One block card in the blocks list for the editor-only settings file:
        caption `⚙ <name>` + include checkbox + Save/✕, then an editable TOML
        textarea. Include=false by default; while included, edits sync into the
        linked message chunk (the "link" semantics)."""
        row = tk.Frame(self.app.blocks_inner, bg="#fffbf0", highlightbackground="#d6d2c5", highlightthickness=1)
        row.pack(fill="x", pady=2, padx=2)
        heading = tk.Frame(row, bg="#fffbf0", height=32)
        heading.pack(fill="x")
        heading.pack_propagate(False)
        tk.Label(heading, text="⚙", bg="#fffbf0", font=("Segoe UI Emoji", 9)).pack(side="left", padx=6)
        name = Path(state["path"]).name
        tk.Label(heading, text=name, font=("ui-monospace", 10, "bold"), bg="#fffbf0", anchor="w").pack(side="left", fill="x", expand=True, padx=4)
        tk.Label(heading, text="settings · not in chat unless included", font=("ui-monospace", 7), fg="#77776d", bg="#fffbf0").pack(side="right", padx=5)

        # Source of truth is the store (chunk attached or not). Toggling links
        # / unlinks WITHOUT rebuilding the blocks panel — the settings card is
        # stable and the checkbox reflects the new state immediately.
        include_var = tk.BooleanVar(value=bool(self.app._settings_chunk_attached()))

        def on_include() -> None:
            value = bool(include_var.get())
            self.app.settings_editor["include"] = value
            self.app._apply_settings_include(state["path"], value)

        tk.Checkbutton(heading, text="include in chat", variable=include_var, command=on_include,
                       bg="#fffbf0", font=("ui-monospace", 8)).pack(side="right", padx=4)

        def on_save() -> None:
            self.app._settings_save()

        tk.Button(heading, text="✕", width=3, font=("ui-monospace", 8, "bold"), bg="#ece9de", relief="flat",
                  command=self.app._close_model_settings).pack(side="right", padx=1)
        tk.Button(heading, text="Save", width=5, font=("ui-monospace", 8, "bold"), bg="#ece9de", relief="flat",
                  command=on_save).pack(side="right", padx=1)

        area = tk.Text(row, wrap="none", height=6, font=("SFMono-Regular", 11), bg="#fffdf5", fg="#171713",
                       insertbackground="#171713", padx=12, pady=8)
        area.pack(fill="both", expand=True)
        area.insert("1.0", state.get("content", ""))
        auto_size_text_area(area, min_lines=6)

        def on_modified(_e=None) -> None:
            if not area.edit_modified():
                return
            content = area.get("1.0", "end-1c")
            area.edit_modified(False)
            try:
                self.app._settings_edited(content)
            except Exception:
                pass
            # Keep the card auto-sized to its content.
            auto_size_text_area(area, min_lines=6)

        area.bind("<<Modified>>", on_modified, add="+")

    def _render_file_reference_card(self, index: int, file_ref: Dict[str, Any]) -> None:
        row = tk.Frame(self.app.blocks_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
        row.pack(fill="x", pady=2, padx=2)
        heading = tk.Frame(row, bg="#f4f2eb", height=32)
        heading.pack(fill="x")
        heading.pack_propagate(False)
        source = str(file_ref.get("source") or "")
        tk.Label(heading, text=f"L{index + 1:02d}", font=("ui-monospace", 9, "bold"), fg="#2f6f4f", bg="#f4f2eb").pack(side="left", padx=6)
        tk.Label(heading, text=f"LINK: {source}", font=("ui-monospace", 10, "bold"), bg="#f4f2eb", anchor="w").pack(side="left", fill="x", expand=True, padx=6)
        tk.Label(heading, text=f'{file_ref.get("start", 0)}:{file_ref.get("end", 0)}', font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb").pack(side="right", padx=5)
        tk.Button(heading, text="BLOCK", width=6, font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda r=file_ref: self._materialize_file_reference(r)).pack(side="right", padx=1)
        preview = tk.Text(row, wrap="none", height=3, font=("SFMono-Regular", 11), bg="#fffdf7", fg="#77776d", padx=12, pady=8)
        preview.pack(fill="both", expand=True)
        body = self._read_file_reference_preview(source)
        preview.insert("1.0", body if body is not None else "Referenced file is not loaded yet. Click BLOCK to create an editable unsaved block.")
        auto_size_text_area(preview, min_lines=2)
        preview.configure(state="disabled")

    def _read_file_reference_preview(self, source: str) -> Optional[str]:
        if not source or source.startswith(("http://", "https://")):
            return None
        path_text = source[7:] if source.startswith("file://") else source
        path = Path(path_text)
        if not path.is_absolute():
            path = self.app.working_root / path
        if not path.exists() or not path.is_file():
            return None
        body = read_file_normalized(path)
        if body is None:
            return None
        if len(body) > 4000:
            return body[:4000] + "\n… truncated preview …"
        return body

    def _materialize_file_reference(self, file_ref: Dict[str, Any]) -> None:
        source = str(file_ref.get("source") or "")
        if source.startswith(("http://", "https://")):
            self.app.save_var.set("remote links cannot be materialized without downloading")
            return
        path_text = source[7:] if source.startswith("file://") else source
        path = Path(path_text)
        if not path.is_absolute():
            path = self.app.working_root / path
        body = read_file_normalized(path)
        display = source if source else "untitled.txt"
        if path.exists():
            try:
                display = path.resolve().relative_to(self.app.working_root).as_posix()
            except ValueError:
                display = str(path)
        lang = lang_for_ext(file_ext(display))
        chunk = build_chunk(display, body or "", lang)
        try:
            self.app.backend.apply_edit({"start": int(file_ref.get("start", 0)), "end": int(file_ref.get("end", 0)), "inserted": chunk})
        except Exception as exc:
            self.app.save_var.set(f"file block failed: {exc}")
            return
        self.app.stats_patches += 1
        self.app._refresh_after_projection()
        self.app.save_var.set(f"materialized {display}")

    def _block_header_label(self, card: Dict[str, Any]) -> str:
        block_id = self._backend_block_id_for_card(card)
        if block_id:
            binding = self.app.projections.files.binding(block_id)
            if binding is not None:
                target = Path(binding.file_path)
                try:
                    shown = target.relative_to(self.app.working_root).as_posix()
                except ValueError:
                    shown = str(target)
                return f"FILE: {shown}  |  {block_card_label(card)}"
        return f"PATH: {self._suggest_link_path(card)}  |  {block_card_label(card)}"

    def _suggest_link_path(self, card: Dict[str, Any]) -> str:
        name = str(card.get("name") or "").strip()
        if name and Path(name).suffix:
            return name
        title = str(card.get("title") or "").strip().lower()
        extensions = {
            "c": "c", "cpp": "cpp", "c++": "cpp", "css": "css", "go": "go",
            "html": "html", "java": "java", "javascript": "js", "js": "js",
            "json": "json", "python": "py", "py": "py", "rust": "rs", "rs": "rs",
            "shell": "sh", "sh": "sh", "sql": "sql", "typescript": "ts", "ts": "ts",
            "xml": "xml", "yaml": "yaml", "yml": "yml",
        }
        return f"untitled.{extensions.get(title, 'txt')}"

    def _backend_block_containing_range(self, start: int, end: int):
        for block in self.app.backend.scan():
            if int(block.body_start) <= start and end <= int(block.body_end):
                return block
        return None

    def _backend_block_id_for_card(self, card: Dict[str, Any]) -> Optional[str]:
        start = int(card.get("bodyStart", -1))
        end = int(card.get("bodyEnd", -1))
        candidates = list(self.app.backend.scan())
        for block in candidates:
            if int(block.body_start) == start and int(block.body_end) == end:
                return str(block.id)
        matching_start = [block for block in candidates if int(block.body_start) == start]
        if len(matching_start) == 1:
            return str(matching_start[0].id)
        return None

    def _on_projection_selected(self, card: Dict[str, Any], value: tk.StringVar) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            value.set(ProjectionType.FULL.value)
            self.app.save_var.set("projection unavailable: block changed")
            return
        try:
            self.app.projections.apply(block_id, ProjectionType(value.get()))
        except (ProjectionError, ProjectionMergeConflict, BlockNotFoundError) as exc:
            state = self.app.projections.state(block_id)
            value.set(state.projection_type.value if state else ProjectionType.FULL.value)
            self.app.save_var.set("projection rejected")
            messagebox.showerror("Projection", str(exc), parent=self.app.root)
            return
        self.app.stats_patches += 1
        self._refresh_after_projection()

    def _refresh_after_projection(self) -> None:
        text = self.app.backend.text()
        if "source" in self.app.visible_panels:
            self.app._set_text_without_scroll(self.app.source_text, text)
        self.app._refresh_tree_from_backend()
        self.app._refresh_visible_views(text=text, force_blocks=("blocks" in self.app.visible_panels))
        self.app._schedule_status()
        self.app._schedule_save()

    def _render_image_preview(self, row: tk.Frame, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            return
        panel = tk.Frame(row, bg="#fffdf7")
        panel.pack(fill="x", padx=8, pady=(0, 8))
        try:
            info = self.app.projections.preview_info(block_id)
            body = self.app.backend.text()[int(card.get("bodyStart", 0)):int(card.get("bodyEnd", 0))]
            mime_type, payload = self.app.projections.images.read(body)
            photo = self.app._preview_photo(payload)
            image = tk.Label(panel, image=photo, bg="#fffdf7")
            image.image = photo
            image.pack(side="left", padx=(4, 10), pady=4)
            dimensions = "unknown" if info.width is None or info.height is None else f"{info.width}x{info.height}"
            tk.Label(
                panel,
                text=f"PREVIEW  {mime_type}  {dimensions}  {info.size_bytes:,} bytes",
                font=("ui-monospace", 8), fg="#77776d", bg="#fffdf7",
            ).pack(side="left", padx=4)
        except Exception as exc:
            tk.Label(
                panel,
                text=f"Preview unavailable: {exc}",
                font=("ui-monospace", 8), fg="#a13b28", bg="#fffdf7",
            ).pack(anchor="w", padx=4, pady=4)

    def _link_block_dialog(self, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            self.app.save_var.set("link unavailable: block changed")
            return
        default = self._suggest_link_path(card)
        path = simpledialog.askstring(
            "Link block to disk",
            f"Path (relative to {self.app.working_root}, or an absolute local path):",
            initialvalue=default,
            parent=self.app.root,
        )
        if not path:
            return
        raw_path = Path(path).expanduser()
        allow_external = False
        if raw_path.is_absolute():
            target = raw_path.resolve(strict=False)
            try:
                target.relative_to(self.app.working_root)
            except ValueError:
                if not target.exists():
                    allow_external = messagebox.askyesno(
                        "Create external file?",
                        f"Create and bind this block outside the project root?\n\n{target}",
                        parent=self.app.root,
                    )
                    if not allow_external:
                        return
        try:
            binding = self.app.projections.link_to_file(block_id, path, allow_external=allow_external)
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Link to disk", str(exc), parent=self.app.root)
            return
        self.app.save_var.set(f"linked {Path(binding.file_path).name}")
        self.app._render_blocks()
        log_event("gui_file_linked", block_id=block_id, path=binding.file_path)

    def _sync_block_file(self, card: Dict[str, Any]) -> None:
        block_id = self._backend_block_id_for_card(card)
        if not block_id:
            self.app.save_var.set("sync unavailable: block changed")
            return
        if self.app.projections.files.binding(block_id) is None:
            self._link_block_dialog(card)
            return
        try:
            binding = self.app.projections.sync_to_disk(block_id)
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Sync to disk", str(exc), parent=self.app.root)
            return
        self.app.save_var.set(f"synced {Path(binding.file_path).name}")

    def _set_project_root(self) -> None:
        chosen = filedialog.askdirectory(
            title="Select project root",
            initialdir=str(self.app.working_root),
            parent=self.app.root,
            mustexist=True,
        )
        if not chosen:
            return
        cached_inline = self.app.inline_image_originals.snapshot()
        self.app.working_root = self.app.projections.set_working_root(chosen)
        relocated = OriginalsStore(self.app._inline_image_cache_path())
        for entry in cached_inline.values():
            relocated.set(entry.block_id, entry.full_text, metadata=entry.metadata)
        self.app.inline_image_originals = relocated
        self.app.explorer = ExplorerEngine(
            self.app.backend,
            self.app.working_root,
            state_path=self.app._state_dir() / "explorer-attachments.json",
            registry=self.app.projections.files,
        )
        self.app._explorer_reload()
        self.app._explorer_refresh_modes()
        self.app.save_var.set(f"project root: {self.app.working_root}")
        if "blocks" in self.app.visible_panels:
            self.app._render_blocks()
        self.app._schedule_status()
        log_event("project_root_changed", path=str(self.app.working_root))

    def _open_project_root(self) -> None:
        self.app.working_root.mkdir(parents=True, exist_ok=True)
        try:
            if os.name == "nt":
                os.startfile(str(self.app.working_root))
            elif sys.platform == "darwin":
                subprocess.Popen(["open", str(self.app.working_root)])
            else:
                subprocess.Popen(["xdg-open", str(self.app.working_root)])
        except OSError as exc:
            messagebox.showerror("Open project folder", str(exc), parent=self.app.root)
            return
        self.app.save_var.set(f"opened {self.app.working_root}")
        log_event("project_root_open_requested", path=str(self.app.working_root))

    def _unique_default_path(self, suggestion: str, used: set[str]) -> str:
        candidate = Path(suggestion)
        if candidate.is_absolute():
            candidate = Path(candidate.name)
        if not candidate.name:
            candidate = Path("untitled.txt")
        probe = candidate
        index = 2
        while probe.as_posix() in used:
            probe = candidate.with_name(f"{candidate.stem}_{index}{candidate.suffix}")
            index += 1
        used.add(probe.as_posix())
        return probe.as_posix()

    def _save_all_blocks(self) -> None:
        blocks = list(self.app.tree.get("blocks", []))
        if not blocks:
            self.app.save_var.set("no code blocks to save")
            return
        used_paths: set[str] = set()
        saved: list[str] = []
        failures: list[str] = []
        for card in blocks:
            block_id = self._backend_block_id_for_card(card)
            if not block_id:
                failures.append(str(card.get("name") or "unnamed"))
                continue
            try:
                binding = self.app.projections.files.binding(block_id)
                if binding is not None:
                    result = self.app.projections.sync_to_disk(block_id)
                else:
                    path = self._unique_default_path(self._suggest_link_path(card), used_paths)
                    result = self.app.projections.link_to_file(block_id, path)
                saved.append(result.file_path)
            except (OSError, ProjectionError, ValueError) as exc:
                failures.append(f"{card.get('name') or 'unnamed'}: {exc}")
        self.app._render_blocks()
        if failures:
            self.app.save_var.set(f"saved {len(saved)} block(s); {len(failures)} failed")
            messagebox.showwarning("Save all blocks", "\n".join(failures), parent=self.app.root)
        else:
            self.app.save_var.set(f"saved {len(saved)} block(s) to project root")
        log_event("gui_save_all_blocks", saved=len(saved), failed=len(failures), root=str(self.app.working_root))

    def _check_file_changes(self) -> None:
        try:
            changes = self.app.projections.poll_file_changes()
        except (OSError, ProjectionError, ValueError) as exc:
            messagebox.showerror("Check linked files", str(exc), parent=self.app.root)
            return
        if not changes:
            self.app.save_var.set("linked files unchanged")
            return
        imported = False
        for change in changes:
            if change.kind == "deleted":
                messagebox.showwarning(
                    "Linked file deleted",
                    f"{change.path} was deleted. The editor content was not changed.",
                    parent=self.app.root,
                )
                continue
            answer = messagebox.askyesno(
                "External file change",
                f"Reload {change.path} into its linked block?\n\nChoose No to keep editor content.",
                parent=self.app.root,
            )
            if answer:
                try:
                    self.app.projections.accept_external_change(change)
                    imported = True
                except (ProjectionError, ValueError) as exc:
                    messagebox.showerror("Reload linked file", str(exc), parent=self.app.root)
        if imported:
            self.app._refresh_after_projection()
            self.app.save_var.set("external file changes loaded")
        else:
            self.app.save_var.set(f"{len(changes)} file conflict(s) pending")

    def _on_block_key(self, block, area):
        if not area.winfo_exists():
            return
        auto_size_text_area(area, min_lines=3)
        self.app.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_block_modified(self, block, area):
        if self.app._updating:
            return
        if not area.edit_modified():
            return
        area.edit_modified(False)
        auto_size_text_area(area, min_lines=3)
        self.app._process_block_input(area, block.get("id"))
