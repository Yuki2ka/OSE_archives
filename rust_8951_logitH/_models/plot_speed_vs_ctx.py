#!/usr/bin/env python3
"""
Plot decode speed (tokens/sec) vs context length from the per-model companion
TOML written by gpui_text_editor.

The editor appends one `[ctx, speed]` tuple per generation turn to the
`speed_points` array inside `<model>.gguf.toml` (the companion file sitting
next to the `.gguf`). This script reads that array and plots speed vs context,
so you can see how decode throughput degrades as the KV cache grows.

Usage:
    python plot_speed_vs_ctx.py <model.gguf.toml>
    python plot_speed_vs_ctx.py <model.gguf.toml> --save out.png
    python plot_speed_vs_ctx.py <model.gguf>          # same as the .toml

If no path is given, the script looks for every `*.gguf.toml` in the current
directory and plots each one (overlaid or in a grid).
"""

import argparse
import glob
import math
import sys

try:
    import tomllib  # Python 3.11+
except ModuleNotFoundError:
    try:
        import tomli as tomllib  # pip install tomli
    except ModuleNotFoundError:
        sys.exit("need tomllib (Python 3.11+) or `pip install tomli`")

import matplotlib

matplotlib.use("Agg")  # headless-safe
import matplotlib.pyplot as plt


def companion_toml(path: str) -> str:
    """Normalize a model path or companion path to the <model>.gguf.toml file."""
    if path.endswith(".toml"):
        return path
    if path.endswith(".gguf"):
        return path + ".toml"
    return path


def load_points(toml_path: str):
    """Return a sorted list of (ctx, speed) tuples from the companion TOML."""
    try:
        with open(toml_path, "rb") as f:
            data = tomllib.load(f)
    except FileNotFoundError:
        sys.exit(f"companion file not found: {toml_path}")
    except Exception as exc:  # malformed TOML, etc.
        sys.exit(f"failed to parse {toml_path}: {exc}")

    # `speed_points` is a top-level array, but accept it nested under
    # `[token_stats]` too (a hand-edited file can place it after that header,
    # which TOML then scopes to the table).
    raw = data.get("speed_points")
    if raw is None and isinstance(data.get("token_stats"), dict):
        raw = data["token_stats"].get("speed_points")
    if raw is None:
        raw = []
    points = []
    for row in raw:
        if isinstance(row, (list, tuple)) and len(row) >= 2:
            try:
                ctx = float(row[0])
                speed = float(row[1])
            except (TypeError, ValueError):
                continue
            if speed > 0:
                points.append((ctx, speed))
    points.sort(key=lambda p: p[0])
    return points


def label_for(toml_path: str) -> str:
    import os

    return os.path.basename(toml_path).replace(".gguf.toml", "")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "path",
        nargs="?",
        help="companion <model>.gguf.toml (or the .gguf itself); "
        "omit to plot every *.gguf.toml in the current dir",
    )
    ap.add_argument("--save", help="save the figure to this path instead of showing")
    ap.add_argument(
        "--no-fit",
        action="store_true",
        help="disable the linear regression / trend line",
    )
    args = ap.parse_args()

    if args.path:
        toml_paths = [companion_toml(args.path)]
    else:
        toml_paths = sorted(glob.glob("*.gguf.toml"))
        if not toml_paths:
            sys.exit("no *.gguf.toml found in the current directory")

    series = []
    for tp in toml_paths:
        pts = load_points(tp)
        if pts:
            series.append((label_for(tp), pts))

    if not series:
        sys.exit("no speed_points found in the selected companion file(s)")

    plt.figure(figsize=(10, 6))
    all_ctx = []
    for label, pts in series:
        ctx = [p[0] for p in pts]
        speed = [p[1] for p in pts]
        all_ctx.extend(ctx)
        plt.scatter(ctx, speed, s=18, alpha=0.6, label=f"{label} (n={len(pts)})")

        if not args.no_fit and len(pts) >= 2:
            # Ordinary least squares trend line.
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
    plt.xlabel("context length (tokens, peak KV-cache fill)")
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
