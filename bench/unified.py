#!/usr/bin/env python3
"""
Unified benchmark runner for all ChatML editor implementations.

Runs:
  - JS:  js_bench/4/system-benchmark.mjs
  - Python: py2/bench/run_system.py
  - Rust: discovers latest benchmark_*.json under rust/*/benchmark_results/

Produces a single comparison table with normalized columns.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

try:
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "py2"))
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "py"))
except Exception:
    pass

ROOT = Path(__file__).resolve().parent.parent
JS_BENCH = ROOT / "js_bench" / "4" / "system-benchmark.mjs"
PY2_BENCH = ROOT / "py2" / "bench" / "run_system.py"
PY_BENCH = ROOT / "py" / "bench" / "run.py"


# ─────────────────────────── unified schema ──────────────────────────────────

# {
#   "schema": "unified-benchmark/v1",
#   "generated_at": "<ISO timestamp>",
#   "results": [
#     {
#       "suite": "system",           # "system" | "backend"
#       "implementation": "js2",     # directory / crate name
#       "language": "javascript",    # "javascript" | "python" | "rust"
#       "backend": "piece",          # "piece" | "slot"
#       "scenario": "stream",
#       "total_ms": 46.12,
#       "input_ms": 0.35,
#       "action_ms": 45.69,
#       "max_step_p95_ms": 6.36,
#       "pass": true,
#       "final_chars": 140684,
#       "final_messages": 36,
#       "final_blocks": 108,
#       "ops_per_ms": None          # backend micro only
#     }
#   ]
# }


# ─────────────────────────── JS adapter ─────────────────────────────────────

def run_js(variants: list[str], reps: int = 5, warmup: int = 1, scenarios: str = "paste,stream,edit,reorder") -> str | None:
    cmd = ["node", str(JS_BENCH)]
    cmd += ["--variants", ",".join(variants)]
    cmd += ["--reps", str(reps), "--warmup", str(warmup), "--scenarios", scenarios]
    env = os.environ.copy()
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, env=env)
    # JS benchmark writes JSON to js_bench/4/results/ by default
    path = find_latest_json(ROOT / "js_bench" / "4" / "results")
    if not path:
        path = find_latest_json(ROOT / "js_bench" / "results")
    if not path:
        print(f"JS benchmark failed, no output: {result.stderr}", file=sys.stderr)
        return None
    if result.returncode != 0:
        print(f"JS benchmark had validation failures (still using output): {path}")
    else:
        print(f"  JS results: {path}")
    return path


def adapt_js(path: Path) -> list[dict[str, Any]]:
    data = json.loads(path.read_text(encoding="utf-8"))
    out: list[dict[str, Any]] = []
    for row in data.get("rows", []):
        s = row["summary"]
        out.append({
            "suite": "system",
            "implementation": row["backend"].split("/")[0],
            "language": "javascript",
            "backend": row["backend"].split("/")[1],
            "scenario": row["scenario"],
            "total_ms": s["totalMs"]["median"],
            "input_ms": s["inputMs"]["median"],
            "action_ms": s["interactionMs"]["median"],
            "max_step_p95_ms": s["maxStepMs"]["p95"],
            "pass": s["pass"],
            "final_chars": s["final"]["chars"],
            "final_messages": s["final"]["messages"],
            "final_blocks": s["final"]["blocks"],
            "ops_per_ms": None,
        })
    return out


# ─────────────────────────── Python adapter ──────────────────────────────────

def _read_json_safely(path: Path) -> dict | None:
    """Read JSON with retries on Windows file locks."""
    for attempt in range(10):
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except PermissionError:
            time.sleep(0.3 * (attempt + 1))
        except Exception:
            return None
    return None


def run_py_system(variant: str = "py", reps: int = 5, warmup: int = 1, scenarios: str = "paste,stream") -> str | None:
    """Run py/bench/run.py with --system flag."""
    bench = PY_BENCH  # only py has the Markdown system bench currently
    out_dir = ROOT / "bench" / "unified" / "runs" / variant
    os.makedirs(out_dir, exist_ok=True)
    cmd = [sys.executable, str(bench), "--system", "--sys-chars", "3000", "--sys-batch", "4", "--output", str(out_dir)]
    env = os.environ.copy()
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, env=env)
    if result.returncode != 0:
        print(f"Python {variant} system bench stderr: {result.stderr[:500]}", file=sys.stderr)
    time.sleep(2.0)
    files = sorted(out_dir.glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    if files:
        print(f"  {variant} system results: {files[0]}")
        return str(files[0])
    return None


def run_py(variant: str = "py2", reps: int = 5, warmup: int = 1, scenarios: str = "paste,stream,edit,reorder") -> str | None:
    bench = PY2_BENCH if variant == "py2" else PY_BENCH
    out_dir = ROOT / "bench" / "unified" / "runs" / variant / ("system" if variant == "py2" else "backend")
    os.makedirs(out_dir, exist_ok=True)
    cmd = [sys.executable, str(bench), "--reps", str(reps), "--warmup", str(warmup), "--scenarios", scenarios]
    # py2/run_system.py --output is a file path
    # py/run.py    --output is a directory (for backend micro it writes to benchmark_results/ inside)
    if variant == "py2":
        out_file = out_dir / f"{variant}-system.json"
        cmd += ["--output", str(out_file)]
    else:
        cmd += ["--output", str(out_dir)]
    env = os.environ.copy()
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, env=env)
    if result.returncode != 0:
        print(f"Python {variant} bench stderr: {result.stderr[:500]}", file=sys.stderr)
    time.sleep(2.0)
    files = sorted(out_dir.glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    if files:
        print(f"  {variant} results: {files[0]}")
        return str(files[0])
    return None


def adapt_py(path: Path, variant: str) -> list[dict[str, Any]]:
    data = _read_json_safely(Path(path))
    if not data:
        print(f"  WARNING: could not read {path}", file=sys.stderr)
        return []
    out: list[dict[str, Any]] = []
    rows = data.get("rows", [])
    if not rows and "backend_results" in data:
        rows = [{"scenario": r["scenario"], "backend": r["backend"], "summary": {
            "total_ms": {"median": r["wall_ms"]}, "input_ms": {"median": 0},
            "interaction_ms": {"median": 0}, "max_step_ms": {"p95": 0}, "pass": True,
            "final": {"chars": r.get("final_len"), "messages": None, "blocks": None}
        }} for r in data["backend_results"]]
    for row in rows:
        s = row.get("summary", {})
        out.append({
            "suite": row.get("suite", "system"),
            "implementation": variant,
            "language": "python",
            "backend": row["backend"].split("/")[-1],
            "scenario": row["scenario"],
            "total_ms": s.get("total_ms", {}).get("median") if isinstance(s.get("total_ms"), dict) else (s.get("total_ms", 0) or 0),
            "input_ms": s.get("input_ms", {}).get("median") if isinstance(s.get("input_ms"), dict) else (s.get("input_ms", 0) or 0),
            "action_ms": s.get("interaction_ms", {}).get("median") if isinstance(s.get("interaction_ms"), dict) else (s.get("interaction_ms", 0) or 0),
            "max_step_p95_ms": s.get("max_step_ms", {}).get("p95") if isinstance(s.get("max_step_ms"), dict) else (s.get("max_step_ms", 0) or 0),
            "pass": s.get("pass", True),
            "final_chars": s.get("final", {}).get("chars"),
            "final_messages": s.get("final", {}).get("messages"),
            "final_blocks": s.get("final", {}).get("blocks"),
            "ops_per_ms": s.get("ops_per_ms"),
        })
    return out


# ─────────────────────────── Rust adapter ────────────────────────────────────

def discover_rust_results() -> list[Path]:
    """Find latest rust and rust2 benchmark JSONs."""
    candidates: list[Path] = []
    for sub in ["rust", "rust2", "rustAG8_different_backend_optimization"]:
        d = ROOT / sub / "benchmark_results"
        if d.exists():
            files = sorted(d.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
            if files:
                candidates.append(files[0])
    return candidates


def adapt_rust(path: Path) -> list[dict[str, Any]]:
    data = json.loads(path.read_text(encoding="utf-8"))
    impl = path.parts[-3]  # rust / rust2 / ...
    out: list[dict[str, Any]] = []
    for r in data.get("backend_results", []):
        out.append({
            "suite": "backend",
            "implementation": impl,
            "language": "rust",
            "backend": "piece" if "PieceTable" in r["backend"] else "slot",
            "scenario": r["scenario"],
            "total_ms": r["wall_ms"],
            "input_ms": None,
            "action_ms": None,
            "max_step_p95_ms": None,
            "pass": True,
            "final_chars": r.get("final_len"),
            "final_messages": None,
            "final_blocks": None,
            "ops_per_ms": r.get("ops_per_ms"),
        })
    return out


# ─────────────────────────── helpers ─────────────────────────────────────────

def find_latest_json(directory: Path) -> str | None:
    if not directory.exists():
        return None
    files = sorted(directory.glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
    return str(files[0]) if files else None


def maybe_backend_bench(variant: str) -> list[dict[str, Any]] | None:
    """Run python backend micro-bench if requested."""
    if variant not in ("py", "py2"):
        return None
    bench = ROOT / ("py2/bench/run_backend.py" if variant == "py2" else "py/bench/run.py")
    out_dir = ROOT / "bench" / "unified" / "runs" / variant
    os.makedirs(out_dir, exist_ok=True)
    out_file = out_dir / f"{variant}-backend.json"
    cmd = [sys.executable, str(bench)]
    if variant == "py":
        cmd += ["--backend", "--scenario", "all"]
        # py/bench/run.py writes to benchmark_results/ under cwd; set cwd to out_dir parent
        env = os.environ.copy()
        env["PYTHONUTF8"] = "1"
        result = subprocess.run(cmd, cwd=str(out_dir), capture_output=True, text=True, env=env)
        # Rename the file it produced
        produced = sorted(out_dir.glob("benchmark_*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
        if produced:
            try:
                produced[0].rename(out_file)
            except OSError:
                pass
    else:
        # py2/bench/run_backend.py accepts --output
        cmd += ["--output", str(out_file)]
        env = os.environ.copy()
        env["PYTHONUTF8"] = "1"
    result = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True, env=env)
    if result.returncode != 0:
        print(f"Python {variant} system bench stderr: {result.stderr[:500]}", file=sys.stderr)
    # Wait longer for Python to release file handle on Windows after system bench
    time.sleep(2.0)
    if out_file.exists():
        print(f"  {variant} backend results: {out_file}")
    else:
        files = sorted(out_dir.glob("*.json"), key=lambda p: p.stat().st_mtime, reverse=True)
        if not files:
            return None
        out_file = files[0]
        print(f"  {variant} backend results (fallback): {out_file}")
    data = _read_json_safely(out_file)
    if not data:
        return None
    rows = data.get("backend_results", [])
    if not rows and "results" in data:
        rows = data["results"]
    out: list[dict[str, Any]] = []
    for r in rows:
        out.append({
            "suite": "backend",
            "implementation": variant,
            "language": "python",
            "backend": "piece" if "PieceTable" in r.get("backend", "") else "slot",
            "scenario": r["scenario"],
            "total_ms": r["wall_ms"],
            "input_ms": None,
            "action_ms": None,
            "max_step_p95_ms": None,
            "pass": True,
            "final_chars": r.get("final_len"),
            "final_messages": None,
            "final_blocks": None,
            "ops_per_ms": r.get("ops_per_ms"),
        })
    return out


# ─────────────────────────── comparison table ────────────────────────────────

def print_comparison(results: list[dict[str, Any]]) -> None:
    systems = [r for r in results if r["suite"] == "system"]
    backends = [r for r in results if r["suite"] == "backend"]

    print("\n=== SYSTEM BENCHMARK (source edit -> text -> ChatML parse) ===")
    print(f"{'impl':8s} {'lang':10s} {'backend':8s} {'scenario':10s} {'total':>10s} {'input':>10s} {'action':>10s} {'max p95':>10s} {'pass':5s}")
    print("-" * 85)
    for r in systems:
        print(
            f"{r['implementation']:8s} {r['language']:10s} {r['backend']:8s} {r['scenario']:10s}"
            f" {r['total_ms']:10.2f} {r['input_ms'] or 0:10.2f} {r['action_ms'] or 0:10.2f}"
            f" {r['max_step_p95_ms'] or 0:10.2f} {'PASS' if r['pass'] else 'FAIL':5s}"
        )

    if backends:
        print("\n=== BACKEND MICRO-BENCHMARK (4000 tokens, lower=better) ===")
        print(f"{'impl':8s} {'lang':10s} {'backend':8s} {'scenario':10s} {'wall_ms':>10s} {'ops/ms':>10s}")
        print("-" * 55)
        for r in backends:
            print(
                f"{r['implementation']:8s} {r['language']:10s} {r['backend']:8s} {r['scenario']:10s}"
                f" {r['total_ms']:10.2f} {r.get('ops_per_ms') or 0:10.1f}"
            )


# ───────────────────────────────── main ─────────────────────────────────────

def main() -> None:
    import argparse
    parser = argparse.ArgumentParser(description="Unified cross-language benchmark")
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--scenarios", default="paste,stream,edit,reorder")
    parser.add_argument("--skip-js", action="store_true")
    parser.add_argument("--skip-py", action="store_true")
    parser.add_argument("--skip-py2", action="store_true")
    parser.add_argument("--skip-rust", action="store_true")
    parser.add_argument("--backend-only", action="store_true")
    parser.add_argument("--system-only", action="store_true")
    parser.add_argument("--output", default=None)
    args = parser.parse_args()

    results: list[dict[str, Any]] = []

    # JS system
    if not args.skip_js and not args.backend_only:
        print("Running JS system benchmark...")
        path = run_js(["js=js", "js2=js2"], reps=args.reps, warmup=args.warmup, scenarios=args.scenarios)
        if path:
            results.extend(adapt_js(Path(path)))
            print(f"  JS results: {path}")

    # Python system (uses Markdown workload, not ChatML — included for reference)
    if not args.skip_py2 and not args.backend_only:
        print("Running py2 system benchmark...")
        path = run_py("py2", reps=args.reps, warmup=args.warmup, scenarios=args.scenarios)
        if path:
            results.extend(adapt_py(Path(path), "py2"))
            print(f"  py2 results: {path}")

    if not args.skip_py and not args.backend_only:
        print("Running py system benchmark (Markdown workload)...")
        path = run_py_system("py", reps=args.reps, warmup=args.warmup, scenarios=args.scenarios)
        if path:
            data = _read_json_safely(Path(path))
            if data and "system_results" in data:
                for r in data["system_results"]:
                    scenario = "stream" if "frames" in r else ("paste" if "timeToCards" in r else "unknown")
                    results.append({
                        "suite": "system",
                        "implementation": "py",
                        "language": "python",
                        "backend": "piece" if "PieceTable" in r.get("name", "") else "slot",
                        "scenario": scenario,
                        "total_ms": r.get("wall", 0),
                        "input_ms": None,
                        "action_ms": None,
                        "max_step_p95_ms": None,
                        "pass": True,
                        "final_chars": r.get("finalLen") or r.get("docLen"),
                        "final_messages": None,
                        "final_blocks": r.get("blockCount") or r.get("cards"),
                        "ops_per_ms": None,
                    })
                print(f"  py system results: {path}")

    # Rust backend micro
    if not args.skip_rust and not args.system_only:
        print("Discovering Rust benchmark results...")
        for path in discover_rust_results():
            results.extend(adapt_rust(path))
            print(f"  Rust results: {path}")

    # Python backend micro (separate output so they don't collide)
    if not args.system_only:
        for variant in ("py", "py2"):
            if variant == "py" and args.skip_py:
                continue
            if variant == "py2" and args.skip_py2:
                continue
            print(f"Running {variant} backend micro-bench...")
            bench = maybe_backend_bench(variant)
            if bench:
                results.extend(bench)

    if not results:
        print("No benchmark results collected.")
        sys.exit(1)

    print_comparison(results)

    out = {
        "schema": "unified-benchmark/v1",
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()),
        "results": results,
    }
    out_path = args.output or str(ROOT / "bench" / "unified" / f"unified-{int(time.time())}.json")
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=2)
    print(f"\nUnified report: {out_path}")


if __name__ == "__main__":
    main()
