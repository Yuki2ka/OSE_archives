"""Composition root for SingleTextApp."""

from __future__ import annotations

import tkinter as tk
from pathlib import Path

from src.clipboard import preserve_windows_unicode_clipboard, text_from_tk_clipboard
from .component import AppComponent, ComponentRegistry
from .state import EditState, MediaState, PanelState


class SingleTextApp:
    ROLE_CYCLE = ["system", "assistant", "user", "tool"]

    def __init__(self, root: tk.Tk):
        self.root = root
        root.title("SingleText / ChatML – swappable sync")
        root.minsize(1100, 700)
        root.configure(bg="#f4f2eb")

        self._registry = ComponentRegistry()

        # typed state
        self.edit_state = EditState()
        self.panel_state = PanelState()
        self.media_state = MediaState()

        # legacy compat attributes
        self._copied_text: str | None = None
        root.protocol("WM_DELETE_WINDOW", self._on_close)

        self.working_root = Path(__file__).resolve().parent.parent

        # components (created in dependency order)
        from .components.topbar import TopBar
        from .components.bench_bar import BenchBar
        from .components.statusbar import StatusBar
        from .views.workspace import WorkspacePanel
        from .views.source_editor import SourceEditor
        from .views.explorer_view import ExplorerView
        from .views.message_panel import MessagePanel
        from .views.block_panel import BlockPanel
        from .widgets.media.image_card import ImageCards
        from .widgets.media.audio_card import AudioCards
        from .document_sync import DocumentSync
        from .llm_controller import LlmController
        from .benchmark_runner import BenchmarkRunner
        from .status import StatusController
        from .collapse import CollapsePolicy
        from .kv_highlight import KvHighlight

        self._topbar = TopBar(self)
        self._bench_bar = BenchBar(self)
        self._statusbar = StatusBar(self)
        self._workspace_panel = WorkspacePanel(self)
        self._source_editor = SourceEditor(self)
        self._explorer_view = ExplorerView(self)
        self._message_panel = MessagePanel(self)
        self._block_panel = BlockPanel(self)
        self._image_cards = ImageCards(self)
        self._audio_cards = AudioCards(self)
        self._document_sync = DocumentSync(self)
        self._llm_controller = LlmController(self)
        self._benchmark = BenchmarkRunner(self)
        self._status_ctrl = StatusController(self)
        self._collapse = CollapsePolicy(self)
        self._kv_highlight = KvHighlight(self)

        # bind component methods to app for legacy aliases
        for comp in (
            self._topbar, self._bench_bar, self._statusbar, self._workspace_panel,
            self._source_editor, self._explorer_view, self._message_panel,
            self._block_panel, self._image_cards, self._audio_cards,
            self._document_sync, self._llm_controller, self._benchmark, self._status_ctrl, self._collapse,
            self._kv_highlight,
        ):
            AppComponent(self, comp)

        self._post_compose()

    def _post_compose(self):
        from src.chatml_parser import parse as chatml_parse
        from .utils import build_bench_document, derive_delta, fallback_diff, im_start, SAMPLE
        from .runtime import BACKENDS
        from src.piece_backend import PieceBackend
        from src.projection_manager import ProjectionManager
        from src.originals_store import OriginalsStore
        from src.file_system_registry import FileSystemRegistry
        from src.explorer_engine import ExplorerEngine

        self.backend_kind = tk.StringVar(value="message")
        self.backend = BACKENDS["message"]()
        self.backend.reset(SAMPLE)
        self.projections = self._new_projection_manager()
        self.tree = chatml_parse(SAMPLE)

        self.SAMPLE = SAMPLE
        self.im_start = im_start

        self.known_values = self.edit_state.known
        self.before_states = self.edit_state.before
        self.stats_patches = self.edit_state.patches
        self.proj_after = self.edit_state.projection_after
        self.status_after = self.edit_state.status_after
        self.save_after = self.edit_state.save_after
        self._updating = self.edit_state.updating

        self.visible_panels = self.panel_state.visible
        self.panel_buttons = self.panel_state.buttons
        self._panel_long_press_after = self.panel_state.long_press_after
        self._panel_press_panel = self.panel_state.pressed_panel
        self.panes = self.panel_state.panes
        self.block_views = self.panel_state.block_views
        self.message_views = self.panel_state.message_views
        self.image_views = self.panel_state.image_views
        self.audio_views = self.panel_state.audio_views
        self.audio_players = self.panel_state.audio_players
        self._pane_order = self.panel_state.pane_order
        self._last_fracs = self.panel_state.sash_fractions

        self.inline_image_modes = self.media_state.image_modes
        self._remote_image_fetches = self.media_state.remote_fetches
        self._remote_image_errors = self.media_state.remote_errors
        self._audio_completed = self.media_state.completed_audio
        self._prev_audio_ids = self.media_state.previous_audio_ids
        self._prev_file_ids = self.media_state.previous_file_ids
        self._prev_image_ids = self.media_state.previous_image_ids
        self._prev_block_ids = self.media_state.previous_block_ids
        self._prev_message_ids = self.media_state.previous_message_ids
        self.inline_image_originals = OriginalsStore(self._inline_image_cache_path())

        self.active_message_id: str | None = None
        self.explorer = ExplorerEngine(
            self.backend,
            self.working_root,
            state_path=self._state_dir() / "explorer-attachments.json",
            registry=self.projections.files,
        )
        self._explorer_hover: str | None = None
        self._init_llm()

        self.collapse_messages_var = tk.BooleanVar(value=False)
        self.collapse_blocks_var = tk.BooleanVar(value=False)
        self.destroy_on_collapse = tk.BooleanVar(value=False)
        self.msg_collapse_override: dict[str, bool] = {}
        self.block_collapse_override: dict[str, bool] = {}

        self._topbar.build()
        self._bench_bar.build()
        self._workspace_panel._build_workspace()
        self._statusbar.build()
        self._bind_keys()

        self._reset_document()
        self._apply_panel_layout()
        self._explorer_reload()
        self._schedule_status()

    def _display_path(self, path) -> str:
        s = str(path)
        if s.startswith("\\\\?\\UNC\\"):
            return s[8:]
        elif s.startswith("\\\\?\\"):
            return s[4:]
        return s

    def supports_gguf(self) -> bool:
        return False

    def _msg_spawn_new(self) -> None:
        self._append_chat_message("user", "")

    def _msg_import_file(self) -> None:
        import os
        from tkinter import filedialog
        path = filedialog.askopenfilename(
            parent=self.root,
            filetypes=[("Markdown", "*.md"), ("Text files", "*.txt")]
        )
        if path:
            try:
                with open(path, "r", encoding="utf-8") as f:
                    content = f.read()
                # Infer role from filename
                name = os.path.basename(path).lower()
                stem = name
                for ext in [".markdown", ".md", ".txt"]:
                    if stem.endswith(ext):
                        stem = stem[:-len(ext)]
                        break
                if stem.endswith(".sys") or stem.endswith(".system"):
                    role = "system"
                elif stem.endswith(".assistant"):
                    role = "assistant"
                elif stem.endswith(".tool"):
                    role = "tool"
                elif stem.endswith(".user"):
                    role = "user"
                else:
                    role = "user"
                self._append_chat_message(role, content)
                self.save_var.set(f"Added {self._display_path(path)} as {role} message")
            except Exception as exc:
                self.save_var.set(f"Cannot read note template: {exc}")

    def _on_close(self) -> None:
        for player in self.audio_players.values():
            player.close()
        text = self._copied_text
        if text:
            current = text_from_tk_clipboard(self.root)
            if current == text:
                preserve_windows_unicode_clipboard(text)
        self.root.destroy()

    def __getattr__(self, name: str):
        method = self._registry.lookup(name)
        if method is not None:
            return method
        raise AttributeError(f"SingleTextApp has no attribute {name}")


    def force_auto_size_text_areas(self) -> None:
        # Debounce rapid calls (stream chunks, render updates)
        if getattr(self, "_auto_size_timer", None) is not None:
            return
        self._auto_size_timer = self.root.after(120, self._do_force_auto_size)

    def _do_force_auto_size(self) -> None:
        self._auto_size_timer = None
        try:
            from .utils import auto_size_text_area
        except Exception:
            return
        for view in getattr(self, "message_views", {}).values():
            area = view.get("area") if isinstance(view, dict) else None
            if area and hasattr(area, "winfo_exists") and area.winfo_exists():
                try:
                    auto_size_text_area(area, min_lines=2)
                except Exception:
                    pass
        for view in getattr(self, "block_views", {}).values():
            area = view.get("area") if isinstance(view, dict) else None
            if area and hasattr(area, "winfo_exists") and area.winfo_exists():
                try:
                    auto_size_text_area(area, min_lines=3)
                except Exception:
                    pass
        # Force settings editor area too if present
        for attr in ("_settings_area", "settings_area", "_settings_text"):
            area = getattr(self, attr, None)
            if area and hasattr(area, "winfo_exists") and area.winfo_exists():
                try:
                    auto_size_text_area(area, min_lines=6)
                except Exception:
                    pass


def main() -> None:
    root = tk.Tk()
    app = SingleTextApp(root)
    root.mainloop()
