"""Headless smoke test: message reorder/delete/collapse + panel click modes."""
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, os.path.abspath(os.path.dirname(os.path.dirname(__file__))))

import tkinter as tk
import gui as G


def main() -> int:
    failures = []

    def check(name, ok, detail=""):
        print(f"{'OK  ' if ok else 'FAIL'} {name}" + (f" | {detail}" if detail else ""))
        if not ok:
            failures.append(name)

    tmp = tempfile.TemporaryDirectory()
    tmp_root = Path(tmp.name)
    py_file = tmp_root / "mod.py"
    py_file.write_text("def alpha():\n\tpass\n", encoding="utf-8")

    root = tk.Tk()
    app = G.SingleTextApp(root)
    root.update()
    app.working_root = app.projections.set_working_root(str(tmp_root))
    app.explorer = G.ExplorerEngine(
        app.backend, app.working_root,
        state_path=app._state_dir() / "explorer-attachments.json",
        registry=app.projections.files,
    )
    app._explorer_reload()
    root.update()

    # Drop bindings persisted by earlier smoke runs so counts are absolute.
    for binding in app.projections.files.bindings():
        app.projections.files.unlink(binding.block_id)

    def roles():
        return [m["role"] for m in app.tree["messages"]]

    # Add a third message so reorder is meaningful.
    end = len(app.backend.text())
    app.backend.apply_edit({"start": end, "end": end,
                            "inserted": f"{G.im_start('assistant')}\nreply body\n{G.END}\n"})
    app._flush_projections(); root.update()
    check("3 messages", roles() == ["system", "user", "assistant"], str(roles()))

    # ── 1a. move up / down ──
    assistant_id = app.tree["messages"][2]["id"]
    app._move_message(assistant_id, -1)
    root.update()
    check("move up", roles() == ["system", "assistant", "user"], str(roles()))
    app._move_message(assistant_id, +1)
    root.update()
    check("move down (restore)", roles() == ["system", "user", "assistant"], str(roles()))
    base_text = app.backend.text()
    # Move first up / last down are no-ops.
    app._move_message(app.tree["messages"][0]["id"], -1)
    app._move_message(app.tree["messages"][2]["id"], +1)
    check("boundary moves are no-ops", app.backend.text() == base_text)
    # Reorder preserves bodies byte-exactly (swap twice = identity).
    app._move_message(assistant_id, -1)
    app._move_message(assistant_id, +1)
    check("double swap is identity", app.backend.text() == base_text)

    # ── 1b. delete with linked files ──
    user_id = next(m["id"] for m in app.tree["messages"] if m["role"] == "user")
    app._set_active_message(user_id)
    app._explorer_cycle_path(str(py_file))    # attach full -> binding created
    app._flush_projections(); root.update()
    check("attached before delete", len(app.projections.files.bindings()) == 1)
    app._delete_message(user_id)
    root.update()
    check("message deleted", roles() == ["system", "assistant"], str(roles()))
    check("binding released", len(app.projections.files.bindings()) == 0)
    check("attachment record removed", app.explorer.store.get("mod.py", user_id) is None)
    check("chunk gone from source", "def alpha()" not in app.backend.text())

    # ── 1c. per-card collapse via number label ──
    msg_id = app.tree["messages"][0]["id"]
    view = app.message_views[msg_id]
    check("area visible initially", bool(view["area"].winfo_manager()))
    app._toggle_card_collapse("messages", msg_id)
    root.update()
    check("area collapsed on # click", not view["area"].winfo_manager())
    app._toggle_card_collapse("messages", msg_id)
    root.update()
    check("area expanded on second click", bool(view["area"].winfo_manager()))

    # ── 2. global collapse checkboxes ──
    app.collapse_messages_var.set(True)
    app._on_collapse_all_toggled("messages")
    root.update()
    all_hidden = all(not v["area"].winfo_manager() for v in app.message_views.values())
    check("collapse-all messages", all_hidden)
    # New message respects the checked setting.
    end = len(app.backend.text())
    app.backend.apply_edit({"start": end, "end": end,
                            "inserted": f"{G.im_start('tool')}\ntool body\n{G.END}\n"})
    app._flush_projections(); root.update()
    tool_id = next(m["id"] for m in app.tree["messages"] if m["role"] == "tool")
    check("new card born collapsed", not app.message_views[tool_id]["area"].winfo_manager())
    # Per-card override still works while global is on.
    app._toggle_card_collapse("messages", tool_id)
    root.update()
    check("override expands one card", bool(app.message_views[tool_id]["area"].winfo_manager()))
    app.collapse_messages_var.set(False)
    app._on_collapse_all_toggled("messages")
    root.update()
    all_shown = all(v["area"].winfo_manager() for v in app.message_views.values())
    check("expand-all clears overrides", all_shown)

    # Blocks checkbox.
    app.collapse_blocks_var.set(True)
    app._on_collapse_all_toggled("blocks")
    root.update()
    blocks_hidden = all(not v["area"].winfo_manager() for v in app.block_views.values())
    check("collapse-all blocks", blocks_hidden, f"{len(app.block_views)} blocks")
    app.collapse_blocks_var.set(False)
    app._on_collapse_all_toggled("blocks")
    root.update()

    # ── 1d. role cycle by clicking the title ──
    first_id = app.tree["messages"][0]["id"]
    first_role = app.tree["messages"][0]["role"]
    check("first role is system", first_role == "system", first_role)
    app._cycle_message_role(first_id)
    root.update()
    check("system -> assistant", app.tree["messages"][0]["role"] == "assistant",
          app.tree["messages"][0]["role"])
    new_first = app.tree["messages"][0]["id"]
    app._cycle_message_role(new_first)
    root.update()
    check("assistant -> user", app.tree["messages"][0]["role"] == "user",
          app.tree["messages"][0]["role"])
    new_first = app.tree["messages"][0]["id"]
    app._cycle_message_role(new_first)
    root.update()
    check("user -> tool", app.tree["messages"][0]["role"] == "tool",
          app.tree["messages"][0]["role"])
    new_first = app.tree["messages"][0]["id"]
    app._cycle_message_role(new_first)
    root.update()
    check("tool -> system (wraps)", app.tree["messages"][0]["role"] == "system",
          app.tree["messages"][0]["role"])
    # Body must be untouched by role edits.
    body = app.backend.text()[app.tree["messages"][0]["bodyStart"]:app.tree["messages"][0]["bodyEnd"]]
    check("role cycle keeps body", "concise assistant" in body, body[:40])

    # Role cycle preserves message identity, so explorer attachments never need
    # a delete/recreate or attachment-store re-key.
    target_id = next(m["id"] for m in app.tree["messages"] if m["role"] == "assistant")
    app._set_active_message(target_id)
    link_file = tmp_root / "linked.py"
    link_file.write_text("def carried():\n\tpass\n", encoding="utf-8")
    app._explorer_cycle_path(str(link_file))
    app._flush_projections(); root.update()
    check("attach before role change", app.explorer.mode_for(link_file, target_id) == "full")
    app._cycle_message_role(target_id)   # assistant -> user
    root.update()
    new_target = app.active_message_id
    check("active id remains stable", new_target == target_id,
          f"{target_id} -> {new_target}")
    check("attachment retained without re-key", app.explorer.mode_for(link_file, new_target) == "full")
    # Cycle to none still round-trips after the role edit.
    app._explorer_cycle_path(str(link_file))   # signature
    app._explorer_cycle_path(str(link_file))   # none
    app._flush_projections(); root.update()
    check("post-role detach clean", "def carried" not in app.backend.text())
    app.explorer.store.delete("linked.py", new_target)

    # ── 3. panel buttons: single = toggle (deferred), double = solo ──
    check("all panels visible", app.visible_panels == {"explorer","source","messages","blocks"})
    app._panel_double_click("messages")
    root.update()
    check("double click solos panel", app.visible_panels == {"messages"}, str(app.visible_panels))
    # Single click toggles another panel back on (fire the deferred action directly).
    app._panel_click("blocks")
    check("single click deferred", app._panel_click_after is not None)
    app._panel_click_fire("blocks")
    root.update()
    check("single click toggles on", app.visible_panels == {"messages","blocks"}, str(app.visible_panels))
    # Double click cancels a pending single click.
    app._panel_click("source")
    app._panel_double_click("source")
    root.update()
    check("double cancels pending single", app._panel_click_after is None and app.visible_panels == {"source"},
          str(app.visible_panels))

    root.destroy()
    tmp.cleanup()
    print()
    if failures:
        print("FAILURES:", failures)
        return 1
    print("cards & panels smoke: all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
