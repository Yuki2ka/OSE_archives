#!/usr/bin/env python3
"""
Compile benchmark results from JS, Python, and Rust implementations into
a unified comparison report.
"""
import json
from pathlib import Path

JS_BENCH_DIR = Path("js/bench/benchmark_results")
PY_BENCH_DIR = Path("py/benchmark_results")
RUST_BENCH_DIR = Path("rust/benchmark_results")


def latest_json(directory):
    files = sorted(directory.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    return files[0] if files else None


def load_json(path):
    return json.load(open(path, "r", encoding="utf-8"))


def extract_backend(data, backend, scenario):
    for r in data.get("backend_results", []):
        if r.get("backend") == backend and r.get("scenario") == scenario:
            return r
    return None


def main():
    js_file = latest_json(JS_BENCH_DIR)
    py_file = latest_json(PY_BENCH_DIR)
    rust_files = sorted(RUST_BENCH_DIR.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    rust_file = None
    for f in rust_files:
        data = load_json(f)
        if data.get("backend_results"):
            rust_file = f
            break

    if not all([js_file, py_file, rust_file]):
        print("Missing benchmark files")
        exit(1)

    js_data = load_json(js_file)
    py_data = load_json(py_file)
    rust_data = load_json(rust_file)

    scenarios = ["typing", "llm1", "llm5", "firehose", "swap"]
    backends = ["PieceTable (direct)", "SyncPump (slot)"]

    output = []
    output.append("=" * 120)
    output.append("UNIFIED BENCHMARK COMPARISON")
    output.append(f"JS:       {js_file.name}  ts={js_data.get('timestamp')}")
    output.append(f"Python:   {py_file.name}  ts={py_data.get('timestamp')}")
    output.append(f"Rust:     {rust_file.name}  ts={rust_data.get('timestamp')}")
    output.append("=" * 120)

    # Backend benchmarks table
    output.append("")
    output.append("Backend micro-benchmarks (4000 tokens, lower is better)")
    line = "  scenario     | JS PT     | Py PT     | Ru PT     | JS SP     | Py SP     | Ru SP     |"
    output.append(line)
    output.append("  " + "-" * (len(line) - 2))

    totals_js = [[] for _ in backends]
    totals_py = [[] for _ in backends]
    totals_rust = [[] for _ in backends]

    for sc in scenarios:
        parts = [f"  {sc:12s}"]
        for backend in backends:
            js_r = extract_backend(js_data, backend, sc)
            py_r = extract_backend(py_data, backend, sc)
            rust_r = extract_backend(rust_data, backend, sc)

            js_val = js_r["wall_ms"] if js_r else 0
            py_val = py_r["wall_ms"] if py_r else 0
            rust_val = rust_r["wall_ms"] if rust_r else 0

            parts.append(f"  {js_val:7.2f}ms")
            parts.append(f"  {py_val:7.2f}ms")
            parts.append(f"  {rust_val:7.2f}ms")

            totals_js[backends.index(backend)].append(js_val)
            totals_py[backends.index(backend)].append(py_val)
            totals_rust[backends.index(backend)].append(rust_val)
        output.append("|".join(parts) + "|")

    # Averages
    output.append("")
    output.append("  Averages (wall_ms):")
    for idx, backend in enumerate(backends):
        avg_js = sum(totals_js[idx]) / len(totals_js[idx]) if totals_js[idx] else 0
        avg_py = sum(totals_py[idx]) / len(totals_py[idx]) if totals_py[idx] else 0
        avg_rust = sum(totals_rust[idx]) / len(totals_rust[idx]) if totals_rust[idx] else 0
        output.append(f"    {backend:20s}  JS={avg_js:.2f}ms  Python={avg_py:.2f}ms  Rust={avg_rust:.2f}ms")

    output.append("")
    output.append("  Relative speed (lower = faster, vs JS):")
    for idx, backend in enumerate(backends):
        avg_py = sum(totals_py[idx]) / len(totals_py[idx]) if totals_py[idx] else 0
        avg_rust = sum(totals_rust[idx]) / len(totals_rust[idx]) if totals_rust[idx] else 0
        avg_js = sum(totals_js[idx]) / len(totals_js[idx]) if totals_js[idx] else 0
        if avg_js > 0:
            output.append(f"    {backend:20s}  Python/JS={avg_py/avg_js:.2f}x  Rust/JS={avg_rust/avg_js:.2f}x")

    # System benchmarks
    output.append("")
    output.append("System benchmarks (stream & paste, 3000 chars):")
    if rust_data.get("system_results"):
        for sr in rust_data["system_results"]:
            output.append(
                f"    Rust {sr.get('backend'):20s} {sr.get('workload',''):6s} "
                f"wall={sr.get('wall_ms',0):.1f}ms"
            )
    if py_data.get("system_results"):
        for sr in py_data["system_results"]:
            output.append(
                f"    Python {sr.get('name',''):20s} {sr.get('workload',''):6s} "
                f"wall={sr.get('wall',0):.1f}ms"
            )

    # Stress tests
    output.append("")
    output.append("Stress tests (scale=2):")
    py_stress_shown = False
    for f in sorted(PY_BENCH_DIR.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True):
        data = load_json(f)
        if data.get("stress_results") and not py_stress_shown:
            for st in data["stress_results"]:
                output.append(
                    f"    Python {st.get('name'):20s} total={st.get('totalWall_ms', 0):.1f}ms "
                    f"(p1={st.get('phase1_wall_ms',0):.2f}ms, p2={st.get('phase2_wall_ms',0):.2f}ms, "
                    f"p3={st.get('phase3_wall_ms',0):.2f}ms) pass={st.get('correctness_pass')}"
                )
            py_stress_shown = True
    rust_stress_file = None
    for f in sorted(RUST_BENCH_DIR.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True):
        data = load_json(f)
        if data.get("stress_scale") is not None:
            rust_stress_file = f
            for st in data.get("stress_results", []):
                output.append(
                    f"    Rust {st.get('name'):20s} total={st.get('total_wall_ms', 0):.1f}ms "
                    f"(p1={st.get('phase1_wall_ms',0):.2f}ms, p2={st.get('phase2_wall_ms',0):.2f}ms, "
                    f"p3={st.get('phase3_wall_ms',0):.2f}ms) pass={st.get('correctness_pass')}"
                )
            break

    output.append("")
    output.append("=" * 120)
    print("\n".join(output))
    print("\nDetailed JSON reports:")
    print(f"  JS:       {js_file}")
    print(f"  Python:   {py_file}")
    print(f"  Rust:     {rust_file}")
    if rust_stress_file:
        print(f"  Rust stress: {rust_stress_file}")


if __name__ == "__main__":
    main()
