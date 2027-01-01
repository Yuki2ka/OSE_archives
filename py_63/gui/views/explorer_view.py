import os
import sys
import tkinter as tk
from tkinter import ttk
from typing import Any, Dict, List, Optional

from ..config import EXPLORER_IGNORED_DIRS, LOADING_TAG, LINKED_ROOT
from src.chatml_parser import parse as chatml_parse
from src.explorer_engine import ExplorerEngine, MODE_FULL, MODE_MIXED, MODE_NONE, MODE_SIGNATURE
from src.file_blocks import is_binary_file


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
        tk.Button(toolbar, text="⟳", width=2, font=("ui-monospace", 8, "bold"), bg="#ece9de", relief="flat", command=self.app._explorer_reload).pack(side="left", padx=1)
        tk.Button(toolbar, text="CLEAR MSG", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=self.app._explorer_clear_message).pack(side="left", padx=1)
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
        self._explorer_populate(str(self.app.working_root), "", token=token)
        self._explorer_render_linked_section()
        self._explorer_update_target_label()

    def _explorer_populate(self, abs_dir: str, parent_iid: str, *, token: int | None = None) -> None:
        if token is None:
            token = getattr(self.app, "_explorer_reload_token", 0)
        try:
            entries = sorted(os.listdir(abs_dir), key=str.lower)
        except OSError:
            return
        dirs, files = [], []
        for name in entries:
            path = os.path.join(abs_dir, name)
            if os.path.isdir(path):
                if name not in EXPLORER_IGNORED_DIRS:
                    dirs.append(path)
            else:
                files.append(path)
        self._explorer_insert_batch(parent_iid, dirs + files, 0, token=token)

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
        if end < len(paths):
            self.app.root.after(1, lambda: self._explorer_insert_batch(parent_iid, paths, end, token=token))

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
        path = iid
        if os.path.isdir(path):
            mode = self.app.explorer.folder_mode(path, self.app.active_message_id)
        else:
            mode = self.app.explorer.mode_for(path, self.app.active_message_id)
        tree.set(iid, "mode", mode or "")
        tags = []
        if mode in (MODE_FULL, MODE_SIGNATURE, MODE_MIXED):
            tags.append(mode)
        if os.path.isfile(path) and is_binary_file(path):
            tags.append("binary")
        elif not os.path.exists(path):
            tags.append("missing")
        tree.item(iid, tags=tuple(tags))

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

    def _explorer_on_click(self, event) -> Optional[str]:
        tree = self.app.explorer_tree
        iid = tree.identify_row(event.y)
        if not iid or iid == LINKED_ROOT:
            return None
        region = tree.identify_region(event.x, event.y)
        column = tree.identify_column(event.x)
        if region == "cell" and column == "#1":
            self._explorer_cycle_path(iid)
            return "break"
        return None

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
