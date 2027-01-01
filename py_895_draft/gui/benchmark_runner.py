import time
import tkinter as tk
from tkinter import ttk

from .runtime import BACKENDS
from .utils import percentile, build_bench_document
from bench.stress_scenario import build_full_scenario, StressScenario, RefModel
from src.chatml_parser import parse as chatml_parse
from bench.stress_gui_runner import StressGuiRunner


class BenchmarkRunner:
    def __init__(self, app):
        self.app = app

    # ── shared helpers ─────────────────────────────────────────────────

    def _bench_kinds(self) -> list[str]:
        preferred = ["message", "piece", "slot"]
        return [kind for kind in preferred if kind in BACKENDS]

    def _bench_tree(self):
        if hasattr(self.app.backend, "tree"):
            try:
                self.app.tree = self.app.backend.tree()
                return
            except Exception:
                pass
        self.app.tree = chatml_parse(self.app.backend.text(), getattr(self.app, "tree", None))

    def _render_visible_for_bench(self, *, force: bool = False) -> None:
        text = self.app.backend.text()
        if force or "source" in self.app.visible_panels:
            self.app._set_text_without_scroll(self.app.source_text, text)
            self.app.known_values[self.app.source_text] = text
        if force or "messages" in self.app.visible_panels or "blocks" in self.app.visible_panels or "explorer" in self.app.visible_panels:
            self._bench_tree()
        if force or "messages" in self.app.visible_panels:
            self.app._render_messages()
        if force or "blocks" in self.app.visible_panels:
            self.app._render_blocks()
        if force or "explorer" in self.app.visible_panels:
            try:
                self.app._explorer_refresh_modes()
            except Exception:
                pass
        self.app.root.update()
        try:
            self.app.force_auto_size_text_areas()
        except Exception:
            pass

    def _set_backend_buttons(self, kind: str) -> None:
        self.app.backend_name_var.set(self.app.backend.name)
        for btn in getattr(self.app, '_backend_buttons', []):
            btn.configure(
                bg="#171713" if getattr(btn, '_kind', None) == kind else "#ece9de",
                fg="white" if getattr(btn, '_kind', None) == kind else "#171713",
            )

    # ── system benchmark button ────────────────────────────────────────

    def _run_bench_both(self):
        workload = self.app.bench_case_var.get()
        size = max(1, int(self.app.bench_size_var.get() or "40"))
        batch = max(1, int(self.app.bench_batch_var.get() or "20"))
        kinds = self._bench_kinds()
        self.app.bench_status_var.set("running…")
        self.app.root.update_idletasks()
        visible = ", ".join(sorted(self.app.visible_panels)) or "none"
        lines = [
            f'Running system "{workload}" on {len(kinds)} backend(s)...\n',
            f'Workload={workload} size={size} batch={batch}\n',
            f'Visible panels: {visible}\n',
            "Note: hidden panels are intentionally not rendered in v60 timings.\n\n",
        ]
        saved_kind = self.app.backend_kind.get()
        saved_text = self.app.backend.text()
        results: list[dict] = []

        def fmt(r):
            p95 = percentile(r.get("frames", []), 0.95)
            mx = max(r.get("frames", [0])) if r.get("frames") else 0
            ok = r.get("check", {}).get("ok", False)
            st = "✅ PASS" if ok else "❌ FAIL"
            check = r.get("check", {})
            msg_render = "skipped" if not check.get("messagesVisible") else str(check.get("renderedMessages", 0))
            block_render = "skipped" if not check.get("blocksVisible") else str(check.get("renderedBlocks", 0))
            return (
                f'[{r.get("name")}] {st}\n'
                f'  total wall : {r.get("wall", 0):.1f} ms\n'
                f'  source size: {r.get("chars", 0):,} chars\n'
                f'  batches    : {r.get("operations", 0)}\n'
                f'  p95 frame  : {p95:.2f} ms   max: {mx:.2f} ms\n'
                f'  parsed     : {check.get("parsedMessages", 0)}/{check.get("messages", 0)} msgs, '
                f'{check.get("parsedBlocks", 0)}/{check.get("blocks", 0)} blocks\n'
                f'  rendered   : messages={msg_render}, blocks={block_render}\n'
                f'  doc parses : {r.get("docTreeParses", "-")}   serializes: {r.get("docSerializes", "-")}\n'
            )

        def run_one(kind: str) -> dict:
            self.app.backend_kind.set(kind)
            self.app.backend = BACKENDS[kind]()
            self.app.projections = self.app._new_projection_manager()
            self.app.explorer.backend = self.app.backend
            self.app.explorer.registry = self.app.projections.files
            self._set_backend_buttons(kind)
            self.app._set_text_without_scroll(self.app.source_text, "")
            self.app.known_values[self.app.source_text] = ""
            self.app.tree = chatml_parse("")
            if "messages" in self.app.visible_panels:
                self.app._render_messages()
            if "blocks" in self.app.visible_panels:
                self.app._render_blocks()
            self.app.root.update()

            doc = build_bench_document(size, batch if workload == "mount" else 2)
            t0 = time.perf_counter()
            self.app.backend.reset(doc)
            self._render_visible_for_bench()
            wall = (time.perf_counter() - t0) * 1000
            frames: list[float] = []
            ops = 1

            if workload == "stream":
                self._bench_tree()
                if self.app.tree.get("blocks"):
                    payload = "".join(chr(97 + (i % 26)) for i in range(size * 10))
                    block = self.app.tree["blocks"][0]
                    block_id = str(block.get("id", ""))
                    rel_insert = int(block.get("bodyEnd", 0)) - int(block.get("bodyStart", 0))
                    for at in range(0, len(payload), batch):
                        fs = time.perf_counter()
                        chunk = payload[at:at + batch]
                        try:
                            if hasattr(self.app.backend, "edit_block_body") and block_id:
                                self.app.backend.edit_block_body(block_id, rel_insert, rel_insert, chunk)
                                rel_insert += len(chunk)
                            else:
                                self.app.backend.apply_edit({
                                    "start": int(block["bodyEnd"]),
                                    "end": int(block["bodyEnd"]),
                                    "inserted": chunk,
                                })
                                self._bench_tree()
                                block = self.app.tree["blocks"][0] if self.app.tree.get("blocks") else block
                        except Exception:
                            pass
                        if any(panel in self.app.visible_panels for panel in ("source", "messages", "blocks", "explorer")):
                            self._render_visible_for_bench()
                            if self.app.tree.get("blocks"):
                                block = self.app.tree["blocks"][0]
                        # Prevent GUI freeze: yield control every batch
                        self.app.root.update_idletasks()
                        frames.append((time.perf_counter() - fs) * 1000)
                        ops += 1

            self._bench_tree()
            pm = len(self.app.tree.get("messages", []))
            pb = len(self.app.tree.get("blocks", []))
            cm = len(self.app.message_views)
            cb_ = len(self.app.block_views)
            messages_visible = "messages" in self.app.visible_panels
            blocks_visible = "blocks" in self.app.visible_panels
            parse_ok = (pm == size and pb == size) if workload != "stream" else (pm >= 1 and pb >= 1)
            render_ok = ((not messages_visible) or cm == pm) and ((not blocks_visible) or cb_ == pb)
            stats = getattr(getattr(self.app.backend, "document", None), "stats", {}) or {}
            return {
                "name": self.app.backend.name,
                "wall": wall,
                "operations": ops,
                "frames": frames,
                "check": {
                    "ok": parse_ok and render_ok,
                    "parsedMessages": pm,
                    "parsedBlocks": pb,
                    "renderedMessages": cm,
                    "renderedBlocks": cb_,
                    "messages": size,
                    "blocks": size,
                    "messagesVisible": messages_visible,
                    "blocksVisible": blocks_visible,
                },
                "chars": len(self.app.backend.text()),
                "kind": kind,
                "docTreeParses": stats.get("tree_parses", "-"),
                "docSerializes": stats.get("serializes", "-"),
            }

        def run_index(index: int = 0):
            if index >= len(kinds):
                finish()
                return
            kind = kinds[index]
            self.app.root.after(50, lambda: after_result(run_one(kind), index))

        def after_result(result: dict, index: int):
            results.append(result)
            lines.append(fmt(result))
            self._show_bench_output("\n".join(lines))
            run_index(index + 1)

        def finish():
            if results:
                faster = min(results, key=lambda r: r.get("wall", 0))
                slowest = max(results, key=lambda r: r.get("wall", 0))
                ratio = slowest["wall"] / max(1, faster["wall"])
                lines.append(f"\n── Comparison ──\nFaster total wall: {faster['name']} ({ratio:.2f}x vs slowest)\n")
                frame_results = [r for r in results if r.get("frames")]
                if frame_results:
                    fastest_p95 = min(frame_results, key=lambda r: percentile(r["frames"], 0.95))
                    slowest_p95 = max(frame_results, key=lambda r: percentile(r["frames"], 0.95))
                    p_fast = percentile(fastest_p95["frames"], 0.95)
                    p_slow = percentile(slowest_p95["frames"], 0.95)
                    lines.append(f"Faster p95: {fastest_p95['name']} ({p_slow / max(1, p_fast):.2f}x vs slowest)\n")
                lines.append(f"{'✅ All PASS' if all(r['check']['ok'] for r in results) else '❌ Some FAIL'}\n")

            saved = BACKENDS[saved_kind]()
            saved.reset(saved_text)
            self.app.backend_kind.set(saved_kind)
            self.app.backend = saved
            self.app.projections = self.app._new_projection_manager()
            self.app.explorer.backend = self.app.backend
            self.app.explorer.registry = self.app.projections.files
            self._set_backend_buttons(saved_kind)
            self.app._set_text_without_scroll(self.app.source_text, self.app.backend.text())
            self.app.known_values[self.app.source_text] = self.app.backend.text()
            self.app._refresh_tree_from_backend(preserve_ids=False)
            self.app._refresh_visible_views(force_messages=("messages" in self.app.visible_panels), force_blocks=("blocks" in self.app.visible_panels), force_explorer=("explorer" in self.app.visible_panels))
            self.app.bench_status_var.set("done")
            self._show_bench_output("\n".join(lines))

        run_index(0)

    def _show_bench_output(self, text: str):
        popup = tk.Toplevel(self.app.root)
        popup.title("System Benchmark — All Backends")
        popup.geometry("760x600")
        popup.configure(bg="#fffdf7")
        header = tk.Frame(popup, bg="#d9f44a", height=40)
        header.pack(fill="x")
        header.pack_propagate(False)
        tk.Label(header, text="System Benchmark Results (ALL)", font=("Inter", 12, "bold"), bg="#d9f44a").pack(side="left", padx=16, pady=8)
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
        self.app._runner = StressGuiRunner(self.app, scale, lambda k: BACKENDS[k]())
        self.app._runner.start()
