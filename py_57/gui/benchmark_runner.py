import time
import tkinter as tk
from tkinter import ttk
from typing import Any, List

from .runtime import BACKENDS
from .utils import percentile, build_bench_document
from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.chatml_parser import parse as chatml_parse
from bench.stress_gui_runner import StressGuiRunner


class BenchmarkRunner:
    def __init__(self, app):
        self.app = app

    def _run_bench_both(self):
        workload = self.app.bench_case_var.get()
        size = max(1, int(self.app.bench_size_var.get() or "40"))
        batch = max(1, int(self.app.bench_batch_var.get() or "20"))
        self.app.bench_status_var.set("running…")
        self.app.root.update_idletasks()
        lines = [f'Running system "{workload}" on both backends...\n', f'Workload={workload} size={size} batch={batch}\n', f'Visible: {", ".join(self.app.visible_panels)}\n\n']
        saved_kind = self.app.backend_kind.get()
        saved_text = self.app.source_text.get("1.0", "end-1c")
        results = []

        def fmt(r):
            p95 = percentile(r.get("frames", []), 0.95)
            mx = max(r.get("frames", [0])) if r.get("frames") else 0
            ok = r.get("check", {}).get("ok", False)
            st = "✅ PASS" if ok else "❌ FAIL"
            return f'[{r.get("name")}] {st}\n  total wall : {r.get("wall", 0):.1f} ms\n  source size: {r.get("chars", 0):,} chars\n  batches: {r.get("operations", 0)}\n  p95: {p95:.2f} ms max: {mx:.2f} ms\n  parser: {r.get("check", {}).get("parsedMessages", 0)}/{r.get("check", {}).get("messages", 0)} msgs, {r.get("check", {}).get("parsedBlocks", 0)}/{r.get("check", {}).get("blocks", 0)} blocks\n'

        def run_one(kind, cb):
            self.app.backend_kind.set(kind)
            self.app.backend = BACKENDS[kind]()
            self.app.backend_name_var.set(self.app.backend.name)
            for btn in getattr(self.app, '_backend_buttons', []):
                btn.configure(bg="#171713" if getattr(btn, '_kind', None) == kind else "#ece9de", fg="white" if getattr(btn, '_kind', None) == kind else "#171713")
            self.app._set_text_without_scroll(self.app.source_text, "")
            self.app.known_values[self.app.source_text] = ""
            self.app.tree = chatml_parse("")
            self.app._render_messages()
            self.app._render_blocks()
            self.app.root.update()
            doc = build_bench_document(size, batch if workload == "mount" else 2)
            t0 = time.perf_counter()
            self.app.backend.reset(doc)
            self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
            self.app.known_values[self.app.source_text] = self.app.backend.text()
            self.app.tree = chatml_parse(self.app.backend.text())
            self.app._render_messages()
            self.app._render_blocks()
            self.app.root.update()
            wall = (time.perf_counter() - t0) * 1000
            frames = []
            ops = 1
            if workload == "stream" and self.app.tree.get("blocks"):
                payload = "".join([chr(97 + (i % 26)) for i in range(size * 10)])
                block = self.app.tree["blocks"][0]
                for at in range(0, len(payload), batch):
                    fs = time.perf_counter()
                    chunk = payload[at:at + batch]
                    try:
                        self.app.backend.apply_edit({"start": block["bodyEnd"], "end": block["bodyEnd"], "inserted": chunk})
                        self.app.tree = chatml_parse(self.app.backend.text(), self.app.tree)
                    except Exception:
                        pass
                    self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
                    self.app.known_values[self.app.source_text] = self.app.backend.text()
                    self.app._render_messages()
                    self.app._render_blocks()
                    self.app.root.update()
                    frames.append((time.perf_counter() - fs) * 1000)
                    ops += 1
                    block = self.app.tree["blocks"][0] if self.app.tree.get("blocks") else block
            pm = len(self.app.tree.get("messages", []))
            pb = len(self.app.tree.get("blocks", []))
            cm = len(self.app.message_views)
            cb_ = len(self.app.block_views)
            ok = (pm == size and pb == size and cm == size and cb_ == size) if workload != "stream" else (pb >= 1 and cb_ >= 1)
            res = {"name": self.app.backend.name, "wall": wall, "operations": ops, "frames": frames, "check": {"ok": ok, "parsedMessages": pm, "parsedBlocks": pb, "messages": size, "blocks": size}, "chars": len(self.app.backend.text()), "kind": kind}
            cb(res)

        def after_first(r1):
            results.append(r1)
            lines.append(fmt(r1))
            self._show_bench_output("\n".join(lines))
            self.app.root.after(200, lambda: run_one("slot" if r1["kind"] == "piece" else "piece", after_second))

        def after_second(r2):
            results.append(r2)
            lines.append(fmt(r2))
            if len(results) == 2:
                a, b = results[0], results[1]
                faster = a if a["wall"] <= b["wall"] else b
                ratio = max(a["wall"], b["wall"]) / max(1, min(a["wall"], b["wall"]))
                lines.append(f"\n── Comparison ──\nFaster total wall: {faster['name']} ({ratio:.2f}x)\n")
                if a.get("frames") and b.get("frames"):
                    p95a = percentile(a["frames"], 0.95)
                    p95b = percentile(b["frames"], 0.95)
                    fp = a if p95a <= p95b else b
                    rp = max(p95a, p95b) / max(1, min(p95a, p95b))
                    lines.append(f"Faster p95: {fp['name']} ({rp:.2f}x)\n")
                lines.append(f"{'✅ Both PASS' if all(r['check']['ok'] for r in results) else '❌ Some FAIL'}\n")
            saved = BACKENDS[saved_kind]()
            saved.reset(saved_text)
            self.app.backend_kind.set(saved_kind)
            self.app.backend = saved
            self.app.projections = self.app._new_projection_manager()
            self.app.backend_name_var.set(self.app.backend.name)
            for btn in self.app._backend_buttons:
                btn.configure(bg="#171713" if getattr(btn, '_kind', None) == saved_kind else "#ece9de", fg="white" if getattr(btn, '_kind', None) == saved_kind else "#171713")
            self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
            self.app.known_values[self.app.source_text] = self.app.backend.text()
            self.app.tree = chatml_parse(self.app.backend.text())
            self.app._render_messages()
            self.app._render_blocks()
            self.app.bench_status_var.set("done")
            self._show_bench_output("\n".join(lines))

        run_one("piece", after_first)

    def _show_bench_output(self, text: str):
        popup = tk.Toplevel(self.app.root)
        popup.title("System Benchmark — Both Backends")
        popup.geometry("720x560")
        popup.configure(bg="#fffdf7")
        header = tk.Frame(popup, bg="#d9f44a", height=40)
        header.pack(fill="x")
        header.pack_propagate(False)
        tk.Label(header, text="System Benchmark Results (BOTH)", font=("Inter", 12, "bold"), bg="#d9f44a").pack(side="left", padx=16, pady=8)
        tk.Button(header, text="×", font=("Inter", 16), bg="#d9f44a", relief="flat", command=popup.destroy).pack(side="right", padx=12)
        out = tk.Text(popup, wrap="none", font=("SFMono-Regular", 11), bg="#171713", fg="#f4f2eb", insertbackground="#ff5b35", padx=16, pady=12)
        out.insert("1.0", text)
        out.configure(state="disabled")
        vsb = ttk.Scrollbar(popup, orient="vertical", command=out.yview)
        out.configure(yscrollcommand=vsb.set)
        vsb.pack(side="right", fill="y")
        out.pack(fill="both", expand=True)
        bf = tk.Frame(popup, bg="#fffdf7", height=40)
        bf.pack(fill="x")
        bf.pack_propagate(False)
        tk.Button(bf, text="Close", bg="#171713", fg="white", font=("ui-monospace", 10, "bold"), relief="flat", padx=16, command=popup.destroy).pack(side="right", padx=16, pady=8)

    def _run_stress_visual(self):
        scale = max(1, min(5, int(self.app.stress_scale_var.get() or "2")))
        self.app.bench_status_var.set("stress: starting...")
        self.app._runner = StressGuiRunner(self.app, scale, lambda k: PieceBackend() if k == "piece" else SlotBackend())
        self.app._runner.start()
