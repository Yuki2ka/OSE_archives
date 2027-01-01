#!/usr/bin/env python3
"""
Aggregate benchmark results from JS, Python, Rust (and JS2) into unified comparison table.
Expects JSON files produced by:
  - js_bench/system-benchmark.mjs
  - cross_lang_bench/system_benchmark.py
  - rust/core/src/bin/system_benchmark_v2.rs (or benchmark.rs)
  - cross_lang_bench/cross_lang_benchmark.mjs

It will look for latest JSON in common locations.

Usage:
  python cross_lang_bench/compare_results.py
  python cross_lang_bench/compare_results.py --js-dir js_bench/results --py-dir cross_lang_bench/benchmark_results --rust-dir rust/benchmark_results
"""
import argparse
import json
from pathlib import Path
from typing import List, Dict, Any
import statistics

def find_latest(dir_path: Path, pattern="*.json"):
    if not dir_path.exists():
        return None
    files = sorted(dir_path.glob(pattern), key=lambda p: p.stat().st_mtime, reverse=True)
    return files[0] if files else None

def load_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except Exception as e:
        print(f"Failed to load {path}: {e}")
        return None

def extract_rows(data: Dict[str, Any]) -> List[Dict[str, Any]]:
    """
    Normalize different report formats into list of rows:
    Each row: {scenario, backend, totalMs median, p95, inputMs median, etc., pass}
    Supports:
      - system-benchmark.mjs format: {rows: [{scenario, backend, summary:{pass, totalMs:{median,p95}, inputMs, interactionMs, maxStepMs, final:{chars,messages,blocks}}}]}
      - Python system_benchmark.py format: same as JS (we made it similar)
      - cross-lang format: same
    """
    rows = []
    if not data:
        return rows
    if "rows" in data:
        for r in data["rows"]:
            # summary may be nested
            summary = r.get("summary", {})
            rows.append({
                "scenario": r.get("scenario"),
                "backend": r.get("backend"),
                "pass": summary.get("pass", True),
                "total_median": summary.get("totalMs", {}).get("median", 0),
                "total_p95": summary.get("totalMs", {}).get("p95", 0),
                "input_median": summary.get("inputMs", {}).get("median", 0),
                "interaction_median": summary.get("interactionMs", {}).get("median", 0),
                "max_step_p95": summary.get("maxStepMs", {}).get("p95", 0),
                "final_chars": summary.get("final", {}).get("chars", 0),
                "final_messages": summary.get("final", {}).get("messages", 0),
                "final_blocks": summary.get("final", {}).get("blocks", 0),
            })
    elif "backend_results" in data:
        # older format
        for r in data["backend_results"]:
            rows.append({
                "scenario": r.get("scenario"),
                "backend": r.get("backend"),
                "pass": True,
                "total_median": r.get("wall_ms", 0),
                "total_p95": r.get("wall_ms", 0),
                "input_median": 0,
                "interaction_median": 0,
                "max_step_p95": 0,
                "final_chars": r.get("final_len", 0),
                "final_messages": 0,
                "final_blocks": 0,
            })
    return rows

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--js-dir", default="src_root/js_bench/results")
    parser.add_argument("--js_bench-dir", default="js_bench/4/results")
    parser.add_argument("--cross-dir", default="cross_lang_bench/benchmark_results")
    parser.add_argument("--py-dir", default="cross_lang_bench/benchmark_results")
    parser.add_argument("--rust-dir", default="rust/benchmark_results")
    parser.add_argument("--output", default=None)
    args = parser.parse_args()

    search_dirs = {
        "js": [Path(args.js_dir), Path(args.js_bench_dir), Path("src_root/js_bench"), Path("js_bench")],
        "cross": [Path(args.cross_dir), Path("cross_lang_bench/benchmark_results")],
        "py": [Path(args.py_dir)],
        "rust": [Path(args.rust_dir)],
    }

    all_rows = []
    found_files = []

    for lang, dirs in search_dirs.items():
        latest = None
        for d in dirs:
            if not d.exists():
                continue
            # look for system-benchmark or cross-lang files
            candidates = list(d.glob("*.json")) + list(d.glob("**/*.json"))
            if not candidates:
                continue
            # pick most recent that has rows or backend_results
            candidates_sorted = sorted(candidates, key=lambda p: p.stat().st_mtime, reverse=True)
            for c in candidates_sorted:
                data = load_json(c)
                if not data:
                    continue
                rows = extract_rows(data)
                if rows:
                    latest = c
                    found_files.append((lang, c))
                    all_rows.extend(rows)
                    break
            if latest:
                break

    if not all_rows:
        print("No benchmark results found. Run benchmarks first:")
        print("  node js_bench/system-benchmark.mjs")
        print("  node cross_lang_bench/cross_lang_benchmark.mjs --quick")
        print("  python cross_lang_bench/system_benchmark.py --quick")
        return

    print("="*140)
    print("UNIFIED CROSS-LANGUAGE BENCHMARK COMPARISON")
    for lang, path in found_files:
        print(f"  {lang}: {path}")
    print("="*140)

    # Group by scenario
    scenarios = sorted(set(r["scenario"] for r in all_rows))
    backends = sorted(set(r["backend"] for r in all_rows))

    print("\nGrouped by scenario:")
    print("-"*140)
    header = f"{'scenario':<10} {'backend':<32} {'check':<6} {'total median':>14} {'p95':>10} {'input med':>12} {'action med':>12} {'max step p95':>14} {'result':>18}"
    print(header)
    print("-"*140)
    for sc in scenarios:
        sc_rows = [r for r in all_rows if r["scenario"]==sc]
        for row in sorted(sc_rows, key=lambda r: r["backend"]):
            result = f"{row['final_chars']}ch {row['final_messages']}m/{row['final_blocks']}b"
            print(f"{row['scenario']:<10} {row['backend']:<32} {'PASS' if row['pass'] else 'FAIL':<6} {row['total_median']:>12.2f}ms {row['total_p95']:>8.2f}ms {row['input_median']:>10.2f}ms {row['interaction_median']:>10.2f}ms {row['max_step_p95']:>12.2f}ms {result:>18}")
        print()

    # Summary averages
    print("\nAverages per backend (total median across scenarios):")
    backend_totals = {}
    for row in all_rows:
        backend_totals.setdefault(row["backend"], []).append(row["total_median"])
    for backend, vals in sorted(backend_totals.items()):
        avg = statistics.mean(vals) if vals else 0
        median = statistics.median(vals) if vals else 0
        print(f"  {backend:<32} avg={avg:.2f}ms median={median:.2f}ms (n={len(vals)})")

    # Relative to js/piece reference
    print("\nRelative speed vs js/piece (reference):")
    ref_key = None
    for k in backend_totals.keys():
        if "js/piece" in k.lower():
            ref_key = k
            break
    if ref_key is None:
        for k in backend_totals.keys():
            if "piece" in k.lower() and "js" in k.lower():
                ref_key = k
                break
    # fallback to first
    if ref_key is None and backend_totals:
        ref_key = list(backend_totals.keys())[0]
    if ref_key:
        ref_median = statistics.median(backend_totals[ref_key])
        print(f"  Reference: {ref_key} median {ref_median:.2f}ms")
        for backend, vals in sorted(backend_totals.items()):
            if backend == ref_key:
                continue
            med = statistics.median(vals)
            ratio = med / ref_median if ref_median else 0
            faster = "faster" if med < ref_median else "slower"
            print(f"  {backend:<32} {med:.2f}ms  {ratio:.2f}x vs ref ({faster})")

    # Correctness check
    fails = [r for r in all_rows if not r["pass"]]
    if fails:
        print(f"\n⚠️  {len(fails)} FAILURES detected (invalid timing):")
        for r in fails:
            print(f"  - {r['scenario']}/{r['backend']}")
    else:
        print("\n✅ All reported runs PASS validation")

    if args.output:
        out_path = Path(args.output)
        out_path.write_text(json.dumps({"rows": all_rows, "files": [str(p) for _,p in found_files]}, indent=2))
        print(f"\nAggregated JSON: {out_path}")

if __name__ == "__main__":
    main()
