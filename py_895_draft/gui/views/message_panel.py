import tkinter as tk
from tkinter import messagebox
from typing import Any, Dict, List, Optional

from src.chatml_parser import START, END
from src.explorer_engine import MODE_NONE
from src.telemetry import log_event
from ..utils import auto_size_text_area


class MessagePanel:
    def __init__(self, app):
        self.app = app
        self._draft_role = "user"

    def _sync_message_cards(self, text: str) -> None:
        msgs = self.app.tree.get("messages", [])
        ids = [m.get("id") for m in msgs]
        if set(ids) != set(self.app._prev_message_ids) or len(ids) != len(self.app._prev_message_ids):
            if getattr(self.app, "_skip_message_recreation", False):
                self.app._prev_message_ids = ids
                self.app._skip_message_recreation = False
                return
            self.app._render_messages()
            return
        for idx, msg in enumerate(msgs):
            view = self.app.message_views.get(msg.get("id"))
            if not view:
                self.app._render_messages()
                return
            try:
                view["row"].pack_forget()
                view["row"].pack(fill="x", pady=2, padx=2)
                view["num"].config(text=str(idx + 1).zfill(2))
                view["title"].config(text=msg.get("role", ""))
                view["range"].config(text=f'{msg.get("bodyStart", 0)}:{msg.get("bodyEnd", 0)}')
                view["up"].config(state="normal" if idx else "disabled")
                view["down"].config(state="normal" if idx < len(msgs) - 1 else "disabled")
            except tk.TclError:
                self.app._render_messages()
                return
            area = view["area"]
            if self.app.root.focus_get() is not area:
                body = text[msg.get("bodyStart", 0):msg.get("bodyEnd", 0)]
                if area.get("1.0", "end-1c") != body:
                    self.app._set_text_without_scroll(area, body)
                    auto_size_text_area(area, min_lines=2)
            else:
                auto_size_text_area(area, min_lines=2)
        self.app._prev_message_ids = ids
        self._apply_active_message_highlight()
        try:
            self.app.force_auto_size_text_areas()
        except Exception:
            pass

    def _cycle_draft_role(self) -> None:
        roles = ["user", "assistant", "system", "tool"]
        current = self._draft_role
        try:
            idx = roles.index(current)
            self._draft_role = roles[(idx + 1) % len(roles)]
        except ValueError:
            self._draft_role = roles[0]
        self._render_messages()

    def _render_draft_card(self, idx: int) -> None:
        row = tk.Frame(self.app.messages_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
        row.pack(fill="x", pady=4, padx=2)
        heading = tk.Frame(row, bg="#f4f2eb", height=32)
        heading.pack(fill="x")
        heading.pack_propagate(False)
        
        num = tk.Label(heading, text=str(idx + 1).zfill(2), font=("ui-monospace", 9, "bold"), fg="#ff5b35", bg="#f4f2eb")
        num.pack(side="left", padx=6)
        
        title = tk.Label(heading, text=f"{self._draft_role} (draft)", font=("ui-monospace", 10, "italic", "bold"), bg="#f4f2eb", anchor="w", cursor="hand2")
        title.pack(side="left", fill="x", expand=True, padx=6)
        title.bind("<Button-1>", lambda e: self._cycle_draft_role())
        
        draft_lbl = tk.Label(heading, text="DRAFT CARD", font=("ui-monospace", 8, "bold"), fg="#77776d", bg="#ece9de", padx=4)
        draft_lbl.pack(side="right", padx=6)
        
        area = tk.Text(row, wrap="word", height=2, font=("SFMono-Regular", 11), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
        area.pack(fill="both")
        
        is_connected = [False]
        
        def on_draft_change(event=None):
            if is_connected[0]:
                return
            content = area.get("1.0", "end-1c")
            if not content.strip():
                return
            is_connected[0] = True
            
            # 1. Append message to backend text
            role = self._draft_role
            self.app._skip_message_recreation = True
            self.app._append_chat_message(role, content)
            
            # 2. Sync tree to get the new ID
            self.app._sync_current_tree()
            msgs = self.app.tree.get("messages", [])
            if not msgs:
                return
            new_msg = msgs[-1]
            new_id = new_msg.get("id")
            
            # 3. Transform headers to match a real card
            title.config(text=role, font=("ui-monospace", 10, "bold"))
            title.unbind("<Button-1>")
            title.bind("<Button-1>", lambda e, mid=new_id: self._cycle_message_role(mid))
            draft_lbl.destroy()
            
            range_lbl = tk.Label(heading, text=f'{new_msg.get("bodyStart", 0)}:{new_msg.get("bodyEnd", 0)}', font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)
            close_state = "UNFINISHED" if not new_msg.get("closed", False) else "CLOSED"
            tk.Label(heading, text=close_state, font=("ui-monospace", 7), fg="#77776d", bg="#f4f2eb").pack(side="right")
            
            tk.Button(heading, text="✕", width=2, font=("ui-monospace", 8, "bold"), fg="#a13b28", bg="#f4f2eb", relief="flat", command=lambda mid=new_id: self._delete_message(mid)).pack(side="right", padx=(1, 4))
            down = tk.Button(heading, text="▼", width=2, font=("ui-monospace", 7), bg="#ece9de", relief="flat", state="disabled", command=lambda mid=new_id: self._move_message(mid, +1))
            down.pack(side="right", padx=1)
            up = tk.Button(heading, text="▲", width=2, font=("ui-monospace", 7), bg="#ece9de", relief="flat", state=("normal" if idx > 0 else "disabled"), command=lambda mid=new_id: self._move_message(mid, -1))
            up.pack(side="right", padx=1)
            tk.Button(heading, text="SAVE", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda mid=new_id: self._save_individual_message(mid)).pack(side="right", padx=1)
            
            # 4. Bind as a real message card
            area.unbind("<Key>")
            area.unbind("<FocusIn>")
            self.app.known_values[area] = content
            area.edit_modified(False)
            area.bind("<Key>", lambda e, m=new_msg, a=area: self._on_message_key(m, a), add="+")
            area.bind("<<Modified>>", lambda e, m=new_msg, a=area: self._on_message_modified(m, a), add="+")
            area.bind("<FocusIn>", lambda e, mid=new_id: self.app._set_active_message(mid), add="+")
            
            # Register in views
            self.app.message_views[new_id] = {
                "row": row, "area": area, "title": title, "range": range_lbl,
                "num": num, "up": up, "down": down,
            }
            
            # Re-schedule save, status and projections
            self.app._schedule_save()
            self.app._schedule_status()
            self.app._schedule_projections(0)
            
        area.bind("<Key>", lambda e: self.app.root.after(10, on_draft_change), add="+")
        area.bind("<FocusIn>", lambda e, mid=None: self.app._set_active_message(mid), add="+")

    def _render_messages(self):
        try:
            y_frac = self.app.messages_canvas.yview()[0]
        except Exception:
            y_frac = 0.0

        for child in list(self.app.messages_inner.children.values()):
            child.destroy()
        self.app.message_views.clear()
        msgs = self.app.tree.get("messages", [])
        if not msgs:
            self.app._prev_message_ids = []
            lbl = tk.Label(self.app.messages_inner, text=f"No messages.\nAdd {START}system and {END}", fg="#77776d", bg="#f4f2eb", font=("ui-monospace", 10), justify="center")
            lbl.pack(pady=20)
            self._render_draft_card(0)
            return
        for idx, msg in enumerate(msgs):
            row = tk.Frame(self.app.messages_inner, bg="#f4f2eb", highlightbackground="#d6d2c5", highlightthickness=1)
            row.pack(fill="x", pady=2, padx=2)
            heading = tk.Frame(row, bg="#f4f2eb", height=32)
            heading.pack(fill="x")
            heading.pack_propagate(False)
            message_id = msg.get("id")
            num = tk.Label(heading, text=str(idx + 1).zfill(2), font=("ui-monospace", 9, "bold"), fg="#ff5b35", bg="#f4f2eb", cursor="hand2")
            num.pack(side="left", padx=6)
            num.bind("<Button-1>", lambda e, mid=message_id: self.app._toggle_card_collapse("messages", mid))
            title = tk.Label(heading, text=msg.get("role", ""), font=("ui-monospace", 10, "bold"), bg="#f4f2eb", anchor="w", cursor="hand2")
            title.pack(side="left", fill="x", expand=True, padx=6)
            title.bind("<Button-1>", lambda e, mid=message_id: self._cycle_message_role(mid))
            tk.Button(heading, text="✕", width=2, font=("ui-monospace", 8, "bold"), fg="#a13b28", bg="#f4f2eb", relief="flat", command=lambda mid=message_id: self._delete_message(mid)).pack(side="right", padx=(1, 4))
            down = tk.Button(heading, text="▼", width=2, font=("ui-monospace", 7), bg="#ece9de", relief="flat", state=("normal" if idx < len(msgs) - 1 else "disabled"), command=lambda mid=message_id: self._move_message(mid, +1))
            down.pack(side="right", padx=1)
            up = tk.Button(heading, text="▲", width=2, font=("ui-monospace", 7), bg="#ece9de", relief="flat", state=("normal" if idx > 0 else "disabled"), command=lambda mid=message_id: self._move_message(mid, -1))
            up.pack(side="right", padx=1)
            tk.Button(heading, text="SAVE", font=("ui-monospace", 7, "bold"), bg="#ece9de", relief="flat", command=lambda mid=message_id: self._save_individual_message(mid)).pack(side="right", padx=1)
            range_lbl = tk.Label(heading, text=f'{msg.get("bodyStart", 0)}:{msg.get("bodyEnd", 0)}', font=("ui-monospace", 8), fg="#77776d", bg="#f4f2eb")
            range_lbl.pack(side="right", padx=8)
            close_state = "UNFINISHED" if not msg.get("closed", False) else "CLOSED"
            tk.Label(heading, text=close_state, font=("ui-monospace", 7), fg="#77776d", bg="#f4f2eb").pack(side="right")
            area = tk.Text(row, wrap="word", height=2, font=("SFMono-Regular", 11), bg="#fffdf7", fg="#171713", insertbackground="#ff5b35", padx=12, pady=8)
            collapsed = self.app._card_collapsed("messages", message_id)
            if not collapsed:
                if idx == len(msgs) - 1:
                    area.pack(fill="both", expand=True)
                else:
                    area.pack(fill="both")
            body = self.app.backend.text()[msg.get("bodyStart", 0):msg.get("bodyEnd", 0)]
            area.insert("1.0", body)
            auto_size_text_area(area, min_lines=2)
            self.app.known_values[area] = body
            area.bind("<Key>", lambda e, m=msg, a=area: self._on_message_key(m, a), add="+")
            area.bind("<<Modified>>", lambda e, m=msg, a=area: self._on_message_modified(m, a), add="+")
            area.bind("<FocusIn>", lambda e, mid=message_id: self.app._set_active_message(mid), add="+")
            for widget in (heading, range_lbl):
                widget.bind("<Button-1>", lambda e, mid=message_id: self.app._set_active_message(mid), add="+")
            self.app.message_views[message_id] = {
                "row": row, "area": area, "title": title, "range": range_lbl,
                "num": num, "up": up, "down": down,
            }
            
        # Only spawn new draft card if the last message is system or assistant
        should_render_draft = False
        if not msgs:
            should_render_draft = True
        else:
            last_role = msgs[-1].get("role", "")
            if last_role in ("assistant", "system"):
                should_render_draft = True
                
        if should_render_draft:
            self._render_draft_card(len(msgs))

        self.app._prev_message_ids = [m.get("id") for m in msgs]
        self._apply_active_message_highlight()
        try:
            self.app.force_auto_size_text_areas()
        except Exception:
            pass

        try:
            self.app.messages_canvas.configure(scrollregion=self.app.messages_canvas.bbox("all"))
            self.app.messages_canvas.yview_moveto(y_frac)
        except Exception:
            pass

    def _cycle_message_role(self, message_id: str) -> None:
        self.app._sync_current_tree()
        msgs = self.app.tree.get("messages", [])
        index = next((i for i, m in enumerate(msgs) if m.get("id") == message_id), None)
        if index is None:
            return
        msg = msgs[index]
        current = str(msg.get("role", ""))
        try:
            new_role = self.app.ROLE_CYCLE[(self.app.ROLE_CYCLE.index(current) + 1) % len(self.app.ROLE_CYCLE)]
        except ValueError:
            new_role = self.app.ROLE_CYCLE[0]
        if hasattr(self.app.backend, "set_message_role"):
            self.app.backend.set_message_role(message_id, new_role)
        else:
            text = self.app.backend.text()
            open_start = int(msg.get("openStart", 0))
            open_end = int(msg.get("openEnd", open_start))
            line = text[open_start:open_end]
            after = len(START)
            if current and current != "unnamed":
                found = line.find(current, after)
                if found < 0:
                    return
                role_start = open_start + found
                role_end = role_start + len(current)
            else:
                role_start = role_end = open_start + after
            self.app.backend.apply_edit({"start": role_start, "end": role_end, "inserted": new_role})
        self.app.stats_patches += 1
        self.app._schedule_projections(0)
        self.app._schedule_status()
        self.app._schedule_save()
        self.app._explorer_update_target_label()
        self.app.save_var.set(f"role: {current or '?'} → {new_role}")
        log_event("gui_message_role_cycled", message_id=message_id, role=new_role)

    @staticmethod
    def _message_span(msg: Dict[str, Any]) -> tuple[int, int]:
        start = int(msg.get("openStart", 0))
        end = int(msg.get("closeEnd", msg.get("bodyEnd", 0)))
        return start, end

    def _move_message(self, message_id: str, direction: int) -> None:
        self.app._sync_current_tree()
        msgs = self.app.tree.get("messages", [])
        index = next((i for i, m in enumerate(msgs) if m.get("id") == message_id), None)
        if index is None:
            return
        other = index + direction
        if other < 0 or other >= len(msgs):
            return
        if hasattr(self.app.backend, "move_message"):
            if not self.app.backend.move_message(message_id, direction):
                return
        else:
            first, second = (msgs[other], msgs[index]) if direction < 0 else (msgs[index], msgs[other])
            text = self.app.backend.text()
            a_start, a_end = self._message_span(first)
            b_start, b_end = self._message_span(second)
            if a_end > b_start:
                self.app.save_var.set("cannot reorder: malformed message spans")
                return
            between = text[a_end:b_start]
            swapped = text[b_start:b_end] + between + text[a_start:a_end]
            self.app.backend.apply_edit({"start": a_start, "end": b_end, "inserted": swapped})
        self.app.stats_patches += 1
        self.app._set_active_message(message_id)
        self.app._schedule_projections(0)
        self.app._schedule_status()
        self.app._schedule_save()
        log_event("gui_message_moved", message_id=message_id, direction=direction)

    def _delete_message(self, message_id: str) -> None:
        self.app._sync_current_tree()
        msg = next((m for m in self.app.tree.get("messages", []) if m.get("id") == message_id), None)
        if msg is None:
            return
        for record in self.app.explorer.attachments_for_message(message_id):
            if record.mode != MODE_NONE:
                self.app.explorer.set_mode(self.app.explorer.abs_path(record.path), self.app.tree, message_id, MODE_NONE)
                self.app._sync_current_tree()
            self.app.explorer.store.delete(record.path, message_id)
        msg = next((m for m in self.app.tree.get("messages", []) if m.get("id") == message_id), None)
        if msg is None:
            return
        for card in list(self.app.tree.get("blocks", [])):
            if card.get("messageId") != message_id:
                continue
            backend_id = self.app._backend_block_id_for_card(card)
            if backend_id:
                try:
                    self.app.projections.files.unlink(backend_id)
                    self.app.projections.originals.delete(backend_id)
                except Exception:
                    pass
        if hasattr(self.app.backend, "delete_message"):
            self.app.backend.delete_message(message_id)
        else:
            start, end = self._message_span(msg)
            text = self.app.backend.text()
            while end < len(text) and text[end] == "\n":
                end += 1
            self.app.backend.apply_edit({"start": start, "end": end, "inserted": ""})
        if self.app.active_message_id == message_id:
            self.app.active_message_id = None
        self.app.msg_collapse_override.pop(message_id, None)
        self.app.stats_patches += 1
        self.app._schedule_projections(0)
        self.app._schedule_status()
        self.app._schedule_save()
        self.app._explorer_refresh_modes()
        self.app._explorer_render_linked_section()
        self.app.save_var.set(f"deleted message {msg.get('role', '?')}")
        log_event("gui_message_deleted", message_id=message_id)

    def _save_individual_message(self, message_id: str) -> None:
        self.app._sync_current_tree()
        msg = next((m for m in self.app.tree.get("messages", []) if m.get("id") == message_id), None)
        if msg is None:
            return
        body = self.app.backend.text()[msg.get("bodyStart", 0):msg.get("bodyEnd", 0)]
        from tkinter import filedialog
        path = filedialog.asksaveasfilename(
            parent=self.app.root,
            defaultextension=".md",
            filetypes=[("Markdown", "*.md"), ("Text files", "*.txt")],
            initialfile="message.md"
        )
        if path:
            try:
                with open(path, "w", encoding="utf-8") as f:
                    f.write(body)
                self.app.save_var.set(f"Saved message to {self.app._display_path(path)}")
            except Exception as exc:
                self.app.save_var.set(f"Error saving message: {exc}")

    def _set_active_message(self, message_id: Optional[str]) -> None:
        if message_id == self.app.active_message_id:
            return
        self.app.active_message_id = message_id
        self._apply_active_message_highlight()
        self.app._explorer_update_target_label()
        self.app._explorer_refresh_modes()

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

    def _on_message_key(self, msg, area):
        if not area.winfo_exists():
            return
        auto_size_text_area(area, min_lines=2)
        self.app.before_states[area] = {"value": area.get("1.0", "end-1c")}

    def _on_message_modified(self, msg, area):
        if self.app._updating:
            return
        if not area.edit_modified():
            return
        area.edit_modified(False)
        auto_size_text_area(area, min_lines=2)
        self.app._process_message_input(area, msg.get("id"))
