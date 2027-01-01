import json
from pathlib import Path

p56 = json.loads(Path("Z:\\eds\\bench_py56_fixed.json").read_text())
old = json.loads(Path("Z:\\eds\\bench_old.json").read_text())

rows_p56 = {r["scenario"] + "/" + r["backend"]: r["summary"] for r in p56["rows"]}
rows_old = {r["scenario"] + "/" + r["backend"]: r["summary"] for r in old["rows"]}

print(f"{'scenario/backend':<25} {'py_56 fixed':>12} {'py_56_old':>12} {'delta':>10}")
print("-" * 70)

for key in rows_p56:
    if key in rows_old:
        p56_med = rows_p56[key]["totalMs"]["median"]
        old_med = rows_old[key]["totalMs"]["median"]
        delta = p56_med - old_med
        pct = (delta / old_med * 100) if old_med else 0
        print(f"{key:<25} {p56_med:>10.2f} ms {old_med:>10.2f} ms {delta:>+10.2f} ms ({pct:>+6.1f}%)")

print("\n--- py_56 fixed ---")
for r in p56["rows"]:
    s = r["summary"]
    print(f"{r['scenario']}/{r['backend']}: PASS={s['pass']}, median={s['totalMs']['median']:.2f}ms, p95={s['totalMs']['p95']:.2f}ms")

print("\n--- py_56_old_copy ---")
for r in old["rows"]:
    s = r["summary"]
    print(f"{r['scenario']}/{r['backend']}: PASS={s['pass']}, median={s['totalMs']['median']:.2f}ms, p95={s['totalMs']['p95']:.2f}ms")
