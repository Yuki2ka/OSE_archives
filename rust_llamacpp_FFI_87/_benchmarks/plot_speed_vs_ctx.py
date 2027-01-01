#!/usr/bin/env python3
"""
Plot decode speed (tokens/sec) vs context length from _benchmarks/speed_history.csv.

The CSV contains one row per generation turn with columns including `ctx`
(context length) and `tok_s` (tokens per second). This script reads those
columns and plots speed vs context so you can see how decode throughput
degrades as the KV cache grows.

Usage:
    python plot_speed_vs_ctx.py
    python plot_speed_vs_ctx.py --save out.png
    python plot_speed_vs_ctx.py speed_history.csv
    python plot_speed_vs_ctx.py speed_history.csv --no-fit
"""

import argparse
import csv
import glob
import math
import sys
from pathlib import Path

sys.dont_write_bytecode = True

import matplotlib

matplotlib.use("Agg")  # headless-safe
import matplotlib.pyplot as plt


def load_points(csv_path: str):
    """Return a sorted list of (ctx, speed) tuples from speed_history.csv."""
    path = Path(csv_path)
    if not path.exists():
        sys.exit(f"data file not found: {csv_path}")

    points = []
    with open(path, newline="", encoding="utf-8", errors="replace") as f:
        reader = csv.DictReader(f)
        for row in reader:
            try:
                ctx = float(row.get("ctx", 0))
                speed = float(row.get("tok_s", 0))
            except (TypeError, ValueError):
                continue
            if speed > 0:
                points.append((ctx, speed))
    points.sort(key=lambda p: p[0])
    return points


def label_for(csv_path: str) -> str:
    return Path(csv_path).stem


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "path",
        nargs="?",
        default=None,
        help="path to speed_history.csv (or any CSV with ctx/tok_s columns); "
        "omit to search for speed_history.csv in the current directory",
    )
    ap.add_argument("--save", help="save the figure to this path instead of showing")
    ap.add_argument(
        "--no-fit",
        action="store_true",
        help="disable the linear regression / trend line",
    )
    args = ap.parse_args()

    if args.path:
        csv_paths = [args.path]
    else:
        csv_paths = sorted(glob.glob("speed_history.csv"))
        if not csv_paths:
            csv_paths = sorted(glob.glob("_benchmarks/speed_history.csv"))
        if not csv_paths:
            sys.exit("no speed_history.csv found in the current or _benchmarks directory")

    series = []
    for cp in csv_paths:
        pts = load_points(cp)
        if pts:
            series.append((label_for(cp), pts))

    if not series:
        sys.exit("no plottable rows found in the selected CSV file(s)")

    plt.figure(figsize=(10, 6))
    all_ctx = []
    for label, pts in series:
        ctx = [p[0] for p in pts]
        speed = [p[1] for p in pts]
        all_ctx.extend(ctx)
        plt.scatter(ctx, speed, s=18, alpha=0.6, label=f"{label} (n={len(pts)})")

        if not args.no_fit and len(pts) >= 2:
            n = len(ctx)
            sx = sum(ctx)
            sy = sum(speed)
            sxx = sum(x * x for x in ctx)
            sxy = sum(x * y for x, y in zip(ctx, speed))
            denom = n * sxx - sx * sx
            if denom != 0:
                slope = (n * sxy - sx * sy) / denom
                intercept = (sy - slope * sx) / n
                lo = min(ctx)
                hi = max(ctx)
                plt.plot(
                    [lo, hi],
                    [intercept + slope * lo, intercept + slope * hi],
                    "--",
                    linewidth=1,
                    label=f"{label} trend ({slope:.3f} tok/s per 1k ctx)",
                )

    if all_ctx:
        plt.xlim(left=0, right=max(all_ctx) * 1.05)

    plt.title("Decode speed vs context length")
    plt.xlabel("context length (tokens)")
    plt.ylabel("decode speed (tokens / sec)")
    plt.grid(True, alpha=0.3)
    plt.legend(loc="upper right", fontsize=8)

    if args.save:
        plt.tight_layout()
        plt.savefig(args.save, dpi=150)
        print(f"saved figure -> {args.save}")
    else:
        plt.tight_layout()
        plt.show()


if __name__ == "__main__":
    main()
