import tkinter as tk
from tkinter import ttk


class BenchBar:
    def __init__(self, app):
        self.app = app

    def build(self):
        bar = tk.Frame(self.app.root, bg="#f4f2eb", height=38)
        bar.pack(fill="x")
        bar.pack_propagate(False)
        tk.Label(bar, text="BENCH", font=("ui-monospace", 8, "bold"),
                 fg="#77776d", bg="#f4f2eb").pack(side="left", padx=(16, 8))
        tk.Label(bar, text="Workload", font=("ui-monospace", 8),
                 bg="#f4f2eb").pack(side="left")
        self.app.bench_case_var = tk.StringVar(value="stream")
        ttk.Combobox(bar, textvariable=self.app.bench_case_var,
                     values=["stream", "mount", "structural"], width=18,
                     font=("ui-monospace", 9)).pack(side="left", padx=4)
        tk.Label(bar, text="Size", font=("ui-monospace", 8),
                 bg="#f4f2eb").pack(side="left", padx=(12, 2))
        self.app.bench_size_var = tk.StringVar(value="40")
        tk.Entry(bar, textvariable=self.app.bench_size_var, width=6,
                 font=("ui-monospace", 9)).pack(side="left", padx=2)
        tk.Label(bar, text="Batch", font=("ui-monospace", 8),
                 bg="#f4f2eb").pack(side="left", padx=(12, 2))
        self.app.bench_batch_var = tk.StringVar(value="20")
        tk.Entry(bar, textvariable=self.app.bench_batch_var, width=6,
                 font=("ui-monospace", 9)).pack(side="left", padx=2)
        tk.Label(bar, text="Scale", font=("ui-monospace", 8),
                 bg="#f4f2eb").pack(side="left", padx=(12, 2))
        self.app.stress_scale_var = tk.StringVar(value="2")
        tk.Spinbox(bar, from_=1, to=5, textvariable=self.app.stress_scale_var,
                   width=3, font=("ui-monospace", 9)).pack(side="left", padx=2)
        self.app.bench_status_var = tk.StringVar(value="bench idle")
        tk.Label(bar, textvariable=self.app.bench_status_var,
                 font=("ui-monospace", 8), fg="#77776d",
                 bg="#f4f2eb").pack(side="left", padx=12)
        tk.Button(bar, text="▶ Stress Test", bg="#ff5b35", fg="white",
                  font=("ui-monospace", 9, "bold"), relief="flat",
                  command=self.app._run_stress_visual).pack(side="right", padx=4)
        tk.Button(bar, text="▶ RUN SYSTEM BENCHMARK (BOTH)", bg="#171713",
                  fg="white", font=("ui-monospace", 9, "bold"), relief="flat",
                  padx=16, command=self.app._run_bench_both).pack(side="right", padx=16)
