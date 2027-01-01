import os, sys
sys.path.insert(0, os.path.abspath("."))
import tkinter as tk
import gui as G

root = tk.Tk()
app = G.SingleTextApp(root)
root.update()

# --- Test 1: paste ChatML into source pane (simulate a paste = single big insert) ---
chatml = G.SAMPLE + G.im_start("assistant") + "\npasted reply\n" + G.END + "\n"
w = app.source_text
app._on_source_key(None)                      # records before state
w.insert("end", G.im_start("assistant") + "\npasted reply\n" + G.END + "\n")
w.edit_modified(True)
app._on_source_modified()
root.update()
app._flush_projections()
ok1 = "pasted reply" in app.backend.text()
roles = [m["role"] for m in app.tree["messages"]]
print("T1 paste ChatML into source:", "OK" if ok1 else "FAIL", "| roles:", roles)

# --- Test 2: paste markdown into a message editor ---
msg = app.tree["messages"][0]
view = app.message_views[msg["id"]]
area = view["area"]
app._on_message_key(msg, area)
md = "\n\nnotes.md\n```md\n# pasted markdown\nhello\n```\n"
area.insert("end", md)
area.edit_modified(True)
app._on_message_modified(msg, area)
root.update()
app._flush_projections()
txt = app.backend.text()
ok2 = "# pasted markdown" in txt
# is the new fence recognized as a block?
names = [b.get("name") for b in app.tree["blocks"]]
print("T2 paste md into message:", "OK" if ok2 else "FAIL", "| block names:", names)

# --- Test 3: does pasted ChatML inside a MESSAGE editor split into messages? ---
msg2 = app.tree["messages"][1]
area2 = app.message_views[msg2["id"]]["area"]
app._on_message_key(msg2, area2)
area2.insert("end", "\n" + G.END + "\n" + G.im_start("tool") + "\ninjected\n")
area2.edit_modified(True)
app._on_message_modified(msg2, area2)
root.update()
app._flush_projections()
roles = [m["role"] for m in app.tree["messages"]]
print("T3 paste ChatML into message editor -> roles:", roles)

root.destroy()
