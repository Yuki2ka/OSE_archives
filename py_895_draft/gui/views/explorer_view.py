import json
import os
import sys
from pathlib import Path
import tkinter as tk
from tkinter import ttk
from typing import Any, Dict, List, Optional

from ..config import EXPLORER_IGNORED_DIRS, LOADING_TAG, LINKED_ROOT
from src.chatml_parser import START, END, parse as chatml_parse
from src.explorer_engine import ExplorerEngine, MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE
from src.file_blocks import is_binary_file
from src.llm_provider import ProviderInfo


class ExplorerView:
    def __init__(self, app):
        self.app = app

    def _build_explorer_pane(self):
        pane = tk.Frame(self.app.workspace, bg="#f4f2eb", highlightbackground="#171713", highlightthickness=1)
        self.app.panes["explorer"] = pane
        tk.Label(pane, text="00  Explorer", font=("ui-monospace", 9, "bold"), anchor="w", bg="#f4f2eb").pack(fill="x", padx=12, pady=(6, 0))
        self.app.explorer_info_var = tk.StringVar(value="target: none — click a message")
        tk.Label(pane, textvariable=self.app.explorer_info_var, font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb", anchor="w").pack(fill="x", padx=12)

        toolbar = tk.Frame(pane, bg="#f4f2eb")
        toolbar.pack(fill="x", padx=8, pady=(2, 2))
        tk.Button(toolbar, text="CLEAR MSG", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._explorer_clear_message).pack(side="left", padx=1)
        
        tk.Label(toolbar, text="↻", font=("ui-monospace", 8, "bold"), bg="#f4f2eb").pack(side="left", padx=(4, 1))
        tk.Button(toolbar, text="local API", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._llm_action_local_api).pack(side="left", padx=1)
        tk.Button(toolbar, text="online", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._llm_action_online_api).pack(side="left", padx=1)
        tk.Button(toolbar, text="config", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._llm_action_config_api).pack(side="left", padx=1)
        tk.Button(toolbar, text="x", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._llm_action_clear_virtual_providers).pack(side="left", padx=1)
        
        tk.Label(toolbar, text="click mode cell: full→sig→none", font=("ui-monospace", 7), fg="#77776d", bg="#f4f2eb").pack(side="right")

        wrap = tk.Frame(pane, bg="#f4f2eb")
        wrap.pack(fill="both", expand=True, padx=1, pady=1)
        self.app.explorer_tree = ttk.Treeview(wrap, columns=("mode",), selectmode="browse")
        self.app.explorer_tree.heading("#0", text="file", anchor="w")
        self.app.explorer_tree.heading("mode", text="mode", anchor="w")
        self.app.explorer_tree.column("#0", width=190, stretch=True)
        self.app.explorer_tree.column("mode", width=72, stretch=False, anchor="w")
        vsb = ttk.Scrollbar(wrap, orient="vertical", command=self.app.explorer_tree.yview)
        self.app.explorer_tree.configure(yscrollcommand=vsb.set)
        vsb.pack(side="right", fill="y")
        self.app.explorer_tree.pack(fill="both", expand=True)

        self.app.explorer_tree.tag_configure(MODE_FULL, background="#dcefe2")
        self.app.explorer_tree.tag_configure(MODE_SIGNATURE, background="#fdeed8")
        self.app.explorer_tree.tag_configure(MODE_MIXED, background="#eee9f6")
        self.app.explorer_tree.tag_configure("binary", foreground="#b0aca0")
        self.app.explorer_tree.tag_configure("missing", foreground="#a13b28")
        self.app.explorer_tree.tag_configure("linkedroot", foreground="#77776d")
        self.app.explorer_tree.tag_configure("provider", foreground="#185b88")
        self.app.explorer_tree.tag_configure("provider_active", background="#dbebf8", foreground="#000000")
        self.app.explorer_tree.tag_configure("active_model", background="#dbebf8", foreground="#000000")
        self.app.explorer_tree.tag_configure("loaded_model", background="#dcefe2", foreground="#000000")

        self.app.explorer_tree.bind("<Button-1>", self._explorer_on_click)
        self.app.explorer_tree.bind("<Double-Button-1>", self._explorer_on_double_click)
        self.app.explorer_tree.bind("<<TreeviewOpen>>", self._explorer_on_expand)
        self.app.explorer_tree.bind("<space>", self._explorer_on_space)

    def _explorer_reload(self) -> None:
        # Bump a generation token so any already-scheduled batch insert from
        # the previous working root cannot repopulate stale rows after a new
        # folder is chosen.
        self.app._explorer_reload_token = getattr(self.app, "_explorer_reload_token", 0) + 1
        token = self.app._explorer_reload_token
        tree = self.app.explorer_tree
        tree.delete(*tree.get_children())

        working = Path(self.app.working_root).resolve()
        special_roots = []
        for attr in ("notes_root", "models_root"):
            r = getattr(self.app, attr, None)
            if r:
                r_path = Path(r).resolve()
                if r_path.exists():
                    special_roots.append((attr, r_path))

        self._explorer_populate_sync(str(working), "", token=token)

        for attr, r_path in special_roots:
            r_str = os.path.normpath(str(r_path))
            if not tree.exists(r_str):
                tree.insert("", "end", iid=r_str, text=r_path.name, values=("",))
            for child in list(tree.get_children(r_str)):
                tree.delete(child)
            self._explorer_populate_sync(r_str, r_str, token=token)
            try:
                tree.item(r_str, open=True)
            except Exception:
                pass

        self._explorer_render_linked_section()
        self._explorer_update_target_label()
        try:
            tree.update_idletasks()
            if hasattr(self.app, "root"):
                self.app.root.update_idletasks()
        except Exception:
            pass

    def _explorer_populate_sync(self, abs_dir: str, parent_iid: str, *, token: int | None = None) -> None:
        if token is None:
            token = getattr(self.app, "_explorer_reload_token", 0)
        if token != getattr(self.app, "_explorer_reload_token", 0):
            return
        try:
            entries = sorted(os.listdir(abs_dir), key=str.lower)
        except OSError:
            return
        if not self.app.supports_gguf():
            entries = [e for e in entries if not (e.lower().endswith(".gguf") or e.lower().endswith(".gguf.toml"))]
        tree = self.app.explorer_tree
        is_models_root = hasattr(self.app, "models_root") and Path(abs_dir).resolve() == Path(self.app.models_root).resolve()
        if is_models_root:
            self._explorer_render_virtual_providers(parent_iid)
        
        dirs, files = [], []
        for name in entries:
            path = os.path.join(abs_dir, name)
            if os.path.isdir(path):
                if name not in EXPLORER_IGNORED_DIRS:
                    dirs.append(path)
            else:
                files.append(path)

        for path in dirs + files:
            path_norm = os.path.normpath(path)
            iid = path_norm
            if tree.exists(iid):
                continue
            is_dir = os.path.isdir(path)
            tree.insert(parent_iid, "end", iid=iid, text=os.path.basename(path), values=("",))
            if is_dir:
                tree.insert(iid, "end", text="...loading", values=(LOADING_TAG,))
            self._explorer_apply_row_mode(iid)

    def _explorer_expand_models_root(self, token: int) -> None:
        self._explorer_force_show_special_roots(token)

    def _explorer_force_show_special_roots(self, token: int | None = None) -> None:
        if token is not None and token != getattr(self.app, "_explorer_reload_token", 0):
            return
        tree = self.app.explorer_tree
        for attr in ("models_root", "notes_root"):
            root = getattr(self.app, attr, None)
            if not root:
                continue
            iid = os.path.normpath(str(root))
            if not tree.exists(iid):
                # If the root row itself has not been inserted yet (large folder
                # first batch edge case), do a full reload once.
                continue
            try:
                for child in list(tree.get_children(iid)):
                    tree.delete(child)
                self._explorer_populate(iid, iid, token=token)
                tree.item(iid, open=True)
                tree.see(iid)
            except Exception:
                pass
        try:
            tree.update_idletasks()
        except Exception:
            pass

    def _explorer_populate(self, abs_dir: str, parent_iid: str, *, token: int | None = None) -> None:
        if token is None:
            token = getattr(self.app, "_explorer_reload_token", 0)
        try:
            entries = sorted(os.listdir(abs_dir), key=str.lower)
        except OSError:
            return
        if not self.app.supports_gguf():
            entries = [e for e in entries if not (e.lower().endswith(".gguf") or e.lower().endswith(".gguf.toml"))]
        dirs, files = [], []
        is_models_root = hasattr(self.app, "models_root") and Path(abs_dir).resolve() == Path(self.app.models_root).resolve()
        if is_models_root:
            self._explorer_render_virtual_providers(parent_iid)
        for name in entries:
            path = os.path.join(abs_dir, name)
            if os.path.isdir(path):
                if name not in EXPLORER_IGNORED_DIRS:
                    dirs.append(path)
            else:
                files.append(path)
        self._explorer_insert_batch(parent_iid, dirs + files, 0, token=token)

    def _explorer_render_virtual_providers(self, parent_iid: str) -> None:
        tree = self.app.explorer_tree
        providers = list(getattr(getattr(self.app, "llm", None), "providers", []) or [])
        for provider in providers:
            iid = f"provider://{provider.id}"
            if tree.exists(iid):
                continue
            saved = self.app.llm.settings_path(provider).exists()
            mode = "ACTIVE" if self.app.llm.active and self.app.llm.active.id == provider.id else ("SAVED" if saved else "SAVE")
            tree.insert(parent_iid, "end", iid=iid, text=f"◇ {provider.display_label}", values=(mode,), tags=("provider",))

    def _provider_for_iid(self, iid: str):
        if not iid.startswith("provider://"):
            return None
        pid = iid[len("provider://"):]
        for provider in getattr(getattr(self.app, "llm", None), "providers", []) or []:
            if provider.id == pid:
                return provider
        return None

    def _explorer_insert_batch(self, parent_iid: str, paths: List[str], start: int, *, token: int | None = None) -> None:
        if token is not None and token != getattr(self.app, "_explorer_reload_token", 0):
            return
        try:
            if not self.app.root.winfo_exists():
                return
        except Exception:
            return
        tree = self.app.explorer_tree
        end = min(start + 200, len(paths))
        for i in range(start, end):
            path = os.path.normpath(paths[i])
            iid = path
            if tree.exists(iid):
                continue
            is_dir = os.path.isdir(path)
            tree.insert(parent_iid, "end", iid=iid, text=os.path.basename(path), values=("",))
            if is_dir:
                tree.insert(iid, "end", text="...loading", values=(LOADING_TAG,))
            self._explorer_apply_row_mode(iid)
            self._explorer_auto_open_special_root(iid, is_dir, token)
        if end < len(paths):
            self.app.root.after(1, lambda: self._explorer_insert_batch(parent_iid, paths, end, token=token))

    def _explorer_auto_open_special_root(self, iid: str, is_dir: bool, token: int | None) -> None:
        if not is_dir:
            return
        if token is not None and token != getattr(self.app, "_explorer_reload_token", 0):
            return
        roots = []
        for attr in ("models_root", "notes_root"):
            root = getattr(self.app, attr, None)
            if root:
                roots.append(os.path.normpath(str(root)))
        if os.path.normpath(iid) not in roots:
            return
        tree = self.app.explorer_tree
        try:
            children = tree.get_children(iid)
            if children:
                values = tree.item(children[0], "values")
                if values and values[0] == LOADING_TAG:
                    tree.delete(children[0])
                    self._explorer_populate(iid, iid, token=token)
            tree.item(iid, open=True)
        except Exception:
            pass

    def _explorer_on_expand(self, event=None) -> None:
        iid = self.app.explorer_tree.focus()
        if not iid:
            return
        children = self.app.explorer_tree.get_children(iid)
        if children:
            values = self.app.explorer_tree.item(children[0], "values")
            if values and values[0] == LOADING_TAG:
                self.app.explorer_tree.delete(children[0])
                self._explorer_populate(iid, iid, token=getattr(self.app, "_explorer_reload_token", 0))

    def _explorer_render_linked_section(self) -> None:
        tree = self.app.explorer_tree
        if tree.exists(LINKED_ROOT):
            tree.delete(LINKED_ROOT)
        external = self.app.explorer.external_paths()
        if not external:
            return
        tree.insert("", 0, iid=LINKED_ROOT, text="LINKED FILES", values=("",), open=True, tags=("linkedroot",))
        for display in sorted(external):
            iid = os.path.normpath(display)
            if tree.exists(iid):
                continue
            tags = () if os.path.isfile(display) else ("missing",)
            tree.insert(LINKED_ROOT, "end", iid=iid, text=display, values=("",), tags=tags)
            self._explorer_apply_row_mode(iid)

    def _explorer_apply_row_mode(self, iid: str) -> None:
        tree = self.app.explorer_tree
        if not tree.exists(iid):
            return
        if iid.startswith("provider://"):
            provider = self._provider_for_iid(iid)
            if provider is not None:
                # Mode cell toggles the config editor (EDIT/HIDE); the row is
                # tinted blue when this provider is the active model.
                settings_path = self.app.llm.settings_path(provider)
                editor_open = self._settings_editor_open_for(str(settings_path))
                tree.set(iid, "mode", "HIDE" if editor_open else "EDIT")
                tags = ["provider"]
                if self.app.llm.active and self.app.llm.active.id == provider.id:
                    tags.append("provider_active")
                tree.item(iid, tags=tuple(tags))
            return
        path = iid
        path_lower = path.lower()

        # Model rows (.gguf / model .toml) and config files (.provider.json):
        # the mode cell toggles the editor-only settings dialog (EDIT/HIDE) —
        # it never cycles the include mode; inclusion is a separate checkbox in
        # the settings caption (include=false by default). The row is tinted
        # blue when it is the selected model.
        is_model_toml = path_lower.endswith((".toml", ".gguf.toml")) and not path_lower.endswith(".provider.json") \
            and (self._read_model_path_from_toml(path) is not None or path_lower.endswith(".gguf.toml"))
        if path_lower.endswith((".gguf",)) or is_model_toml or path_lower.endswith(".provider.json"):
            editor_open = self._settings_editor_open_for(path)
            tree.set(iid, "mode", "HIDE" if editor_open else "EDIT")
            tags = []
            llm = getattr(self.app, "llm", None)
            active_model = getattr(llm, "active_model_path", "") or ""
            if active_model and self._model_row_matches(str(active_model), path):
                tags.append("active_model")
            # A .provider.json row is active when its base_url+model match the
            # currently selected provider.
            if path_lower.endswith(".provider.json") and llm is not None:
                try:
                    payload = json.loads(Path(path).read_text(encoding="utf-8"))
                    active = getattr(llm, "active", None)
                    if active and active.base_url == payload.get("base_url") and active.model == payload.get("model"):
                        tags.append("active_model")
                except Exception:
                    pass
            if os.path.isfile(path) and is_binary_file(path):
                tags.append("binary")
            tree.item(iid, tags=tuple(tags))
            return

        if os.path.isdir(path):
            mode = self.app.explorer.folder_mode(path, self.app.active_message_id)
        else:
            mode = self.app.explorer.mode_for(path, self.app.active_message_id)
        tree.set(iid, "mode", mode or "")
        tags = []
        if mode in (MODE_FULL, MODE_SIGNATURE, MODE_MIXED):
            tags.append(mode)

        active_model = getattr(getattr(self.app, "llm", None), "active_model_path", "") or ""
        if active_model:
            act_lower = str(active_model).lower()
            if path_lower == act_lower or path_lower == f"{act_lower}.toml" or (path_lower.endswith(".toml") and path_lower[:-5] == act_lower):
                tags.append("active_model")

        if os.path.isfile(path) and is_binary_file(path):
            tags.append("binary")
        elif not os.path.exists(path):
            tags.append("missing")
        tree.item(iid, tags=tuple(tags))

    @staticmethod
    def _model_row_matches(model_path: str, row: str | Path) -> bool:
        """Does `row` (.gguf or its companion .toml) refer to `model_path`?"""
        row_l = str(row).lower()
        model_l = str(model_path).lower()
        if model_l == row_l:
            return True
        if f"{model_l}.toml" == row_l:
            return True
        if model_l.endswith(".toml") and row_l == model_l[:-5]:
            return True
        if row_l.endswith(".toml") and row_l[:-5] == model_l:
            return True
        try:
            return os.path.realpath(row_l) == os.path.realpath(model_l)
        except Exception:
            return False

    def _explorer_refresh_modes(self) -> None:
        tree = self.app.explorer_tree

        def visit(node: str) -> None:
            for child in tree.get_children(node):
                values = tree.item(child, "values")
                if values and values[0] == LOADING_TAG:
                    continue
                if child != LINKED_ROOT:
                    self._explorer_apply_row_mode(child)
                visit(child)

        visit("")

    def _select_provider_iid(self, iid: str) -> bool:
        provider = self._provider_for_iid(iid)
        if provider is None:
            return False
        self.app.llm.active = provider
        self.app.save_var.set(f"LLM provider active: {provider.display_label}")
        self._explorer_refresh_modes()
        return True

    def _select_provider_file(self, iid: str) -> bool:
        if not str(iid).endswith(".provider.json"):
            return False
        self.app._llm_select_provider_file(iid)
        self._explorer_refresh_modes()
        return True

    def _open_text_file_in_source(self, path: str) -> bool:
        try:
            data = Path(path).read_text(encoding="utf-8")
        except Exception as exc:
            self.app.save_var.set(f"open config failed: {exc}")
            return False
        self.app.backend.reset(data)
        self.app.stats_patches += 1
        self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
        self.app._refresh_tree_from_backend(preserve_ids=False)
        self.app._refresh_visible_views(force_messages=True, force_blocks=True, force_explorer=True)
        self.app._schedule_status()
        self.app.save_var.set(f"opened {Path(path).name}")
        return True

    def _read_model_path_from_toml(self, path: Path) -> Optional[str]:
        try:
            text = path.read_text(encoding="utf-8")
            for raw_line in text.splitlines():
                line = raw_line.split('#')[0].strip()
                if '=' in line:
                    k, v = line.split('=', 1)
                    if k.strip() == "model_path":
                        val = v.strip().strip('"').strip("'")
                        if val:
                            return val
        except Exception:
            pass
        p_str = str(path)
        if p_str.lower().endswith(".toml"):
            without = p_str[:-5]
            if without.lower().endswith(".gguf") or Path(without).exists():
                return without
        return None

    def _explorer_on_click(self, event) -> Optional[str]:
        tree = self.app.explorer_tree
        iid = tree.identify_row(event.y)
        if not iid or iid == LINKED_ROOT:
            return None
        region = tree.identify_region(event.x, event.y)
        column = tree.identify_column(event.x)
        if iid.startswith("provider://"):
            provider = self._provider_for_iid(iid)
            if region == "cell" and column == "#1":
                # Mode cell: toggle the config editor (EDIT/HIDE) on the
                # provider's settings file. Ensure a file exists first so the
                # editor opens with the provider JSON (not empty).
                if provider is not None:
                    settings_path = self.app.llm.settings_path(provider)
                    if not settings_path.exists():
                        self.app._llm_save_virtual_provider(provider)
                    self._toggle_model_settings(str(settings_path))
                return "break"
            if provider is not None:
                # Name click: select the active model (blue highlight).
                self._select_provider_iid(iid)
            return "break"
        lower = str(iid).lower()
        is_model_toml = lower.endswith((".toml", ".gguf.toml")) and not lower.endswith(".provider.json") \
            and (self._read_model_path_from_toml(iid) is not None or lower.endswith(".gguf.toml"))
        is_model_row = lower.endswith(".gguf") or is_model_toml
        if is_model_row:
            if region == "cell" and column == "#1":
                # Mode cell: toggle the editor-only settings dialog (show/hide).
                self._toggle_model_settings(str(iid))
                return "break"
            # Name click: select the model (never opens the editor).
            path = Path(iid)
            if path.suffix.lower() == ".toml":
                model_path = self._read_model_path_from_toml(path)
                if model_path:
                    self.app._llm_select_model_path(model_path, create_toml=False)
                else:
                    self.app._llm_select_model_path(path, create_toml=False)
            else:
                self.app._llm_select_model_path(path, create_toml=True)
            self._explorer_refresh_modes()
            return "break"
        if str(iid).endswith(".provider.json"):
            if region == "cell" and column == "#1":
                # Config file: mode cell toggles the editor-only settings.
                self._toggle_model_settings(str(iid))
            else:
                self._select_provider_file(iid)
            return "break"
        if region == "cell" and column == "#1":
            self._explorer_cycle_path(iid)
            return "break"
        return None

    def _settings_toml_for(self, path: str | Path) -> Path:
        """Settings file for a model/config row.

        A config file (`.toml` companion, `.provider.json`) is its own
        settings file — opened directly. Only a raw `.gguf` gets a companion
        TOML, created when missing."""
        p = Path(path)
        if p.suffix.lower() in (".toml", ".json"):
            return p
        models_root = Path(getattr(self.app, "models_root", None) or (self.app.working_root / "_models"))
        name = p.name
        toml_name = f"{name}.toml" if name.lower().endswith(".gguf") else f"{name}.gguf.toml"
        toml_path = models_root / toml_name
        if not toml_path.exists():
            try:
                toml_path.parent.mkdir(parents=True, exist_ok=True)
                toml_path.write_text(
                    f"# Model config for {name}\n"
                    f"model_path = {str(p.resolve())!r}\n"
                    "ctx_size = 2048\ntemp = 0.7\ntop_k = 40\ntop_p = 0.95\nrepeat_penalty = 1.0\n",
                    encoding="utf-8",
                )
            except Exception:
                pass
        return toml_path

    def _settings_editor_open_for(self, path: str | Path) -> bool:
        state = getattr(self.app, "settings_editor", None)
        if not state:
            return False
        return self._model_row_matches(state.get("path", ""), path)

    def _settings_display_path(self) -> Optional[str]:
        """Display path of the open settings editor (block name it maps to),
        used to skip the parsed duplicate card in the blocks pane."""
        state = getattr(self.app, "settings_editor", None)
        if not state:
            return None
        try:
            return self.app.explorer.display_path(state["path"])
        except Exception:
            return str(state.get("path", ""))

    def _settings_chunk_attached(self) -> bool:
        """True when the settings file's chunk is currently attached (in full
        mode) to any message — the source of truth for the include checkbox.
        When attached, the regular parsed block card is the editor (no
        duplicate card)."""
        state = getattr(self.app, "settings_editor", None)
        if not state:
            return False
        try:
            for m in self.app.tree.get("messages", []):
                if self.app.explorer.mode_for(state["path"], m.get("id", "")) == MODE_FULL:
                    return True
        except Exception:
            pass
        return False

    def _remove_block_card(self, block_id: str) -> None:
        """Remove a single block card in place (no full blocks-panel rebuild)."""
        try:
            view = self.app.block_views.pop(block_id, None)
            if view:
                view["row"].destroy()
            if block_id in self.app._prev_block_ids:
                self.app._prev_block_ids.remove(block_id)
        except Exception:
            pass

    def _toggle_block_include(self, path: str | Path, message_id: str) -> None:
        """Blocks-pane include checkbox: link (attach full) / unlink (detach)
        a file chunk from its message. Detaching removes just that card in
        place — no full rebuild, no card respawn."""
        if not message_id:
            self.app.save_var.set("include: no message to attach to")
            return
        self.app._sync_current_tree()
        # Capture the card id BEFORE detach (the block leaves the tree).
        block_id = None
        for b in self.app.tree.get("blocks", []):
            if b.get("name") == str(path):
                block_id = b.get("id")
                break
        try:
            current = self.app.explorer.mode_for(path, message_id)
        except Exception:
            current = ""
        target = MODE_FULL if current in ("", MODE_NONE) else MODE_NONE
        try:
            result = self.app.explorer.set_mode(path, self.app.tree, message_id, target)
        except Exception as exc:
            self.app.save_var.set(f"include failed: {exc}")
            return
        # Update document views without rebuilding the blocks panel (for a
        # regular file chunk the removed card is handled below; the message
        # panel must refresh so the chunk appears/disappears there).
        self.app._refresh_tree_from_backend()
        text = self.app.backend.text()
        if "source" in self.app.visible_panels and hasattr(self.app, "source_text"):
            try:
                self.app._set_text_without_scroll(self.app.source_text, text)
            except Exception:
                pass
        try:
            self.app._refresh_visible_views(text=text, force_messages=True, force_blocks=False, force_explorer=True)
        except Exception:
            pass
        self._explorer_refresh_modes()
        self.app.stats_patches += 1
        try:
            self.app._schedule_save()
        except Exception:
            pass
        if target == MODE_NONE and block_id:
            self._remove_block_card(block_id)
        if result and not result.ok and result.message:
            self.app.save_var.set(result.message)

    def _settings_sync_from_block(self, name: str, body: str) -> None:
        """A doc-block edit landed on the included settings chunk: keep the
        settings file on disk + editor state in sync with the block body."""
        state = getattr(self.app, "settings_editor", None)
        if not state or not self._settings_chunk_attached():
            return
        engine = self.app.explorer
        try:
            display = engine.display_path(state["path"])
        except Exception:
            display = str(state["path"])
        if display != str(name).strip():
            return
        try:
            Path(state["path"]).write_text(body, encoding="utf-8")
            state["content"] = body
        except Exception:
            pass

    def _toggle_model_settings(self, path: str | Path) -> bool:
        """Mode cell on a model/config row: toggle the editor-only settings
        block in the blocks list (show/hide). Never touches the chat document —
        inclusion is a separate, explicit include checkbox in the block caption."""
        if self._settings_editor_open_for(path):
            self._close_model_settings()
            return True
        return self._open_model_settings(path)

    def _open_model_settings(self, path: str | Path) -> bool:
        """Open the model's settings file as an editor-only block in the blocks
        list. Content is editable but include=false by default: it is NOT
        attached to the chat until the user ticks 'include in chat'. Creates
        the companion TOML when missing."""
        try:
            toml_path = self._settings_toml_for(path)
            try:
                content = toml_path.read_text(encoding="utf-8")
            except Exception:
                content = ""  # new/fresh config: start empty, Save writes it
        except Exception as exc:
            self.app.save_var.set(f"open settings failed: {exc}")
            return False
        # Close any existing settings block first.
        self._close_model_settings()
        state = {"path": str(toml_path), "content": content, "include": False}
        self.app.settings_editor = state
        self.app.save_var.set(f"editing model settings {toml_path.name} (not included in chat)")
        self._explorer_refresh_modes()
        try:
            self.app._render_blocks()
        except Exception:
            pass
        return True

    def _close_model_settings(self) -> None:
        self.app.settings_editor = None
        self._explorer_refresh_modes()
        try:
            self.app._render_blocks()
        except Exception:
            pass

    def _settings_edited(self, content: str) -> None:
        """The settings block content changed: persist to disk and, when the
        config is included in the chat, keep the linked chunk in sync."""
        state = getattr(self.app, "settings_editor", None)
        if not state or state.get("content") == content:
            return
        state["content"] = content
        try:
            Path(state["path"]).write_text(content, encoding="utf-8")
        except Exception:
            return
        if state.get("include"):
            self._apply_settings_include(state["path"], True, content=content)

    def _settings_save(self) -> None:
        state = getattr(self.app, "settings_editor", None)
        if not state:
            return
        try:
            Path(state["path"]).write_text(state["content"], encoding="utf-8")
            self.app.save_var.set(f"saved {Path(state['path']).name}")
        except Exception as exc:
            self.app.save_var.set(f"save settings failed: {exc}")

    def _apply_settings_include(self, path: str, include: bool, content: str | None = None) -> None:
        """Attach/detach the settings config to the active message so it is
        (or is not) part of the chat history / LLM prompt. When attaching with
        `content`, the linked chunk body is seeded with it.

        This is the LIGHT path: the settings card is stable and is never
        rebuilt — only the document/attachment changes and the source view is
        refreshed."""
        message_id = self._explorer_target_id()
        if not message_id:
            self.app.save_var.set("include: no message to attach to")
            return
        self.app._sync_current_tree()
        target = MODE_FULL if include else MODE_NONE
        if include and content is not None and self.app.explorer.mode_for(path, message_id) == MODE_FULL:
            # Already linked: update the chunk body in place (keep in sync).
            result = self.app.explorer.update_attached_body(path, self.app.tree, message_id, content)
        else:
            result = self.app.explorer.set_mode(path, self.app.tree, message_id, target)
        # Update document views WITHOUT rebuilding the blocks panel (the
        # settings card persists; its checkbox reflects the new link state).
        # The MESSAGE panel must refresh so the chunk appears/disappears there.
        self.app._refresh_tree_from_backend()
        text = self.app.backend.text()
        if "source" in self.app.visible_panels and hasattr(self.app, "source_text"):
            try:
                self.app._set_text_without_scroll(self.app.source_text, text)
            except Exception:
                pass
        try:
            self.app._refresh_visible_views(text=text, force_messages=True, force_blocks=False, force_explorer=True)
        except Exception:
            pass
        self._explorer_refresh_modes()
        self.app.stats_patches += 1
        try:
            self.app._schedule_save()
        except Exception:
            pass
        if result and not result.ok and result.message:
            self.app.save_var.set(result.message)

    def _explorer_on_space(self, event=None) -> Optional[str]:
        selection = self.app.explorer_tree.selection()
        if selection and selection[0] != LINKED_ROOT:
            self._explorer_cycle_path(selection[0])
            return "break"
        return None

    def _explorer_on_double_click(self, event) -> Optional[str]:
        tree = self.app.explorer_tree
        iid = tree.identify_row(event.y)
        if not iid or not os.path.isfile(iid):
            return None
        try:
            if os.name == "nt":
                os.startfile(iid)
            elif sys.platform == "darwin":
                subprocess.Popen(["open", iid])
            else:
                subprocess.Popen(["xdg-open", iid])
        except OSError as exc:
            self.app.save_var.set(f"open failed: {exc}")
        return "break"

    def _explorer_target_id(self) -> Optional[str]:
        message = self._active_message()
        if message is not None:
            return str(message.get("id"))
        msgs = self.app.tree.get("messages", [])
        if msgs:
            fallback = str(msgs[-1].get("id"))
            self.app._set_active_message(fallback)
            return fallback
        return None

    def _explorer_insertion_hint(self, message_id: str) -> Optional[int]:
        view = self.app.message_views.get(message_id)
        if not view:
            return None
        area = view.get("area")
        try:
            if self.app.root.focus_get() is not area:
                return None
            caret = int(area.count("1.0", area.index("insert"), "chars")[0])
        except Exception:
            return None
        message = next((m for m in self.app.tree.get("messages", []) if m.get("id") == message_id), None)
        if message is None:
            return None
        return int(message.get("bodyStart", 0)) + caret

    def _explorer_cycle_path(self, path: str) -> None:
        if hasattr(self.app, "notes_root") and str(path).lower().endswith((".txt", ".md", ".markdown")):
            try:
                p = Path(path).resolve()
                if p.is_relative_to(Path(self.app.notes_root).resolve()):
                    role = "system" if ".sys" in p.name.lower() or "system" in p.name.lower() else ("assistant" if ".assistant" in p.name.lower() else ("tool" if ".tool" in p.name.lower() else "user"))
                    content = p.read_text(encoding="utf-8")
                    self.app._append_chat_message(role, content)
                    self.app.save_var.set(f"added {role} template")
                    return
            except Exception as exc:
                self.app.save_var.set(f"template failed: {exc}")
                return
        message_id = self._explorer_target_id()
        if not message_id:
            self.app.save_var.set("no message to attach to")
            return
        if os.path.isdir(path):
            self._explorer_cycle_folder(path, message_id)
            return
        self.app._sync_current_tree()
        result = self.app.explorer.cycle(path, self.app.tree, message_id, insert_at=self._explorer_insertion_hint(message_id))
        self._explorer_after_ops([result], path)

    def _explorer_cycle_folder(self, folder: str, message_id: str) -> None:
        current = self.app.explorer.folder_mode(folder, message_id)
        order = ["", MODE_FULL, MODE_SIGNATURE]
        try:
            target = order[(order.index(current if current in order else "") + 1) % len(order)]
        except ValueError:
            target = MODE_FULL
        target_mode = target or MODE_NONE
        files: List[str] = []
        for dirpath, dirnames, filenames in os.walk(folder):
            dirnames[:] = [d for d in dirnames if d not in EXPLORER_IGNORED_DIRS]
            for name in sorted(filenames, key=str.lower):
                files.append(os.path.join(dirpath, name))
        results = []
        self.app._sync_current_tree()
        for path in files:
            if target_mode != MODE_NONE and is_binary_file(path):
                continue
            results.append(self.app.explorer.set_mode(path, self.app.tree, message_id, target_mode))
            self.app._sync_current_tree()
        self._explorer_after_ops(results, folder)

    def _explorer_clear_message(self) -> None:
        message_id = self._explorer_target_id()
        if not message_id:
            return
        results = []
        self.app._sync_current_tree()
        for record in self.app.explorer.attachments_for_message(message_id):
            if record.mode != MODE_NONE:
                results.append(self.app.explorer.set_mode(self.app.explorer.abs_path(record.path), self.app.tree, message_id, MODE_NONE))
                self.app._sync_current_tree()
        self._explorer_after_ops(results, "message")

    def _sync_current_tree(self) -> None:
        self.app._refresh_tree_from_backend()

    def _explorer_after_ops(self, results: List[Any], label: str) -> None:
        changed = sum(1 for r in results if r.ok and r.changed)
        failed = [r.message for r in results if not r.ok]
        if failed:
            self.app.save_var.set(failed[0])
        elif results:
            last = results[-1]
            self.app.save_var.set(last.message or f"{label}: no change")
        if changed:
            self.app.stats_patches += len(results)
            self.app._refresh_after_projection()
        self._explorer_refresh_modes()
        self._explorer_render_linked_section()

    def _explorer_update_target_label(self) -> None:
        message = self._active_message()
        if message is None:
            self.app.explorer_info_var.set("target: none — click a message")
        else:
            ordinal = int(message.get("ordinal", 0)) + 1
            self.app.explorer_info_var.set(f"target: {message.get('role','?')} #{ordinal}")

    def _set_active_message(self, message_id: Optional[str]) -> None:
        if message_id == self.app.active_message_id:
            return
        self.app.active_message_id = message_id
        self._apply_active_message_highlight()
        self._explorer_update_target_label()
        self._explorer_refresh_modes()

    def _active_message(self) -> Optional[Dict[str, Any]]:
        msgs = self.app.tree.get("messages", [])
        if not msgs:
            return None
        found = next((m for m in msgs if m.get("id") == self.app.active_message_id), None)
        return found

    def _apply_active_message_highlight(self) -> None:
        for message_id, view in self.app.message_views.items():
            row = view.get("row")
            if not row or not row.winfo_exists():
                continue
            if message_id == self.app.active_message_id:
                row.configure(highlightbackground="#2f6f4f", highlightthickness=2)
            else:
                row.configure(highlightbackground="#d6d2c5", highlightthickness=1)
