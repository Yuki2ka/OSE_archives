"""Headless GUI smoke test for the explorer panel (run under Xvfb).

Simulates: load app, pick a temp working root, click a message, cycle a file
through full -> signature -> none -> full via the explorer engine paths the
tree click handler uses, and verify byte-exact round-trips plus mode labels.
"""
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, os.path.abspath(os.path.dirname(os.path.dirname(__file__))))

import tkinter as tk
import gui as G


def flush(root, app):
    root.update()
    app._flush_projections()
    root.update()


def main() -> int:
    failures = []

    def check(name, ok, detail=""):
        print(f"{'OK  ' if ok else 'FAIL'} {name}" + (f" | {detail}" if detail else ""))
        if not ok:
            failures.append(name)

    tmp = tempfile.TemporaryDirectory()
    tmp_root = Path(tmp.name)
    (tmp_root / "src").mkdir()
    py_file = tmp_root / "src" / "mod.py"
    py_file.write_text("def alpha(x):\n\treturn x\n", encoding="utf-8")
    (tmp_root / "notes.txt").write_text("plain\n", encoding="utf-8")
    (tmp_root / "blob.bin").write_bytes(b"\x00\x01\x02")

    root = tk.Tk()
    app = G.SingleTextApp(root)
    root.update()

    # Rebase working root onto the temp project (bypasses the dialog).
    app.working_root = app.projections.set_working_root(str(tmp_root))
    app.explorer = G.ExplorerEngine(
        app.backend, app.working_root,
        state_path=app._state_dir() / "explorer-attachments.json",
        registry=app.projections.files,
    )
    app._explorer_reload()
    root.update()

    items = set(app.explorer_tree.get_children(""))
    check("tree lists root entries", str(tmp_root / "src") in items and str(tmp_root / "notes.txt") in items, str(items))

    # Lazy expand.
    src_iid = str(tmp_root / "src")
    app.explorer_tree.focus(src_iid)
    app.explorer_tree.item(src_iid, open=True)
    app._explorer_on_expand()
    root.update()
    children = app.explorer_tree.get_children(src_iid)
    check("lazy expand shows file", any(c.endswith("mod.py") for c in children), str(children))

    # Click the user message card -> active target.
    user_id = next(m["id"] for m in app.tree["messages"] if m["role"] == "user")
    app._set_active_message(user_id)
    check("target label", "user" in app.explorer_info_var.get(), app.explorer_info_var.get())

    base = app.backend.text()

    # full
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    check("full attach in doc", "def alpha(x):" in app.backend.text())
    check("mode cell full", app.explorer_tree.set(str(py_file), "mode") == G.MODE_FULL,
          app.explorer_tree.set(str(py_file), "mode"))
    check("folder aggregate", app.explorer_tree.set(src_iid, "mode") == G.MODE_FULL,
          app.explorer_tree.set(src_iid, "mode"))
    after_full = app.backend.text()

    # signature
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    check("signature body", "def alpha(x)" in app.backend.text() and "return x" not in app.backend.text())

    # none -> byte-exact
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    check("none restores base", app.backend.text() == base)

    # full again -> byte-exact vs first full
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    check("re-attach byte-exact", app.backend.text() == after_full)

    # message editor still edits correctly after attach (block card exists)
    names = [b.get("name") for b in app.tree["blocks"]]
    check("block card named by path", "src/mod.py" in names, str(names))

    # txt cycles full -> none (no signature support)
    app._explorer_cycle_path(str(tmp_root / "notes.txt"))
    flush(root, app)
    app._explorer_cycle_path(str(tmp_root / "notes.txt"))
    flush(root, app)
    check("txt skips signature", app.explorer.mode_for(tmp_root / "notes.txt", user_id) == "")

    # binary refuses full attach
    result = app.explorer.cycle(str(tmp_root / "blob.bin"), app.tree, user_id)
    check("binary rejected", not result.ok, result.message)

    # start folder cycling from a clean slate
    app._explorer_clear_message()
    flush(root, app)
    check("clear before folder test restores base", app.backend.text() == base)

    # folder cycle attaches all files under src
    app._explorer_cycle_folder(src_iid, user_id)
    flush(root, app)
    check("folder cycle -> full", app.explorer.folder_mode(src_iid, user_id) == G.MODE_FULL)
    app._explorer_cycle_folder(src_iid, user_id)
    flush(root, app)
    check("folder cycle -> signature", app.explorer.folder_mode(src_iid, user_id) == G.MODE_SIGNATURE)
    app._explorer_cycle_folder(src_iid, user_id)
    flush(root, app)
    check("folder cycle -> none, doc restored",
          app.explorer.folder_mode(src_iid, user_id) == "" and app.backend.text() == base)

    # clear message detaches everything and doc equals base again
    app._explorer_cycle_path(str(py_file))
    app._explorer_cycle_path(str(tmp_root / "notes.txt"))
    flush(root, app)
    app._explorer_clear_message()
    flush(root, app)
    check("clear msg restores base", app.backend.text() == base)

    # hand-delete reconcile: attach, delete chunk from source, reconcile downgrades
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    tree = app.tree
    block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
    from src.file_blocks import chunk_span
    span = chunk_span(app.backend.text(), block)
    app.backend.apply_edit({"start": span.start, "end": span.end, "inserted": ""})
    app._sync_current_tree()
    app.explorer.reconcile(app.tree)
    check("hand delete -> mode none, link kept",
          app.explorer.mode_for(py_file, user_id) == "" and app.explorer.store.get("src/mod.py", user_id) is not None)

    # registry integration: attach, external edit detected via FILES poll
    app._explorer_cycle_path(str(py_file))
    flush(root, app)
    py_file.write_text("def alpha(x):\n\treturn x + 1\n", encoding="utf-8")
    changes = app.projections.poll_file_changes()
    check("FILES poll sees external edit", len(changes) == 1 and changes[0].kind == "modified", str(changes))

    root.destroy()
    tmp.cleanup()
    print()
    if failures:
        print("FAILURES:", failures)
        return 1
    print("explorer GUI smoke: all checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
