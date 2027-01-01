#!/usr/bin/env python3
"""
Plot generation speed from _benchmarks/speed_history.csv.

Accepts both local FFI and HTTP/API rows. API rows often do not have reliable
token counts, so symbols/second (symbols_s / chars_s) is treated as a
first-class metric alongside token/second.

Usage:
    python _benchmarks/plot_speed_benchmark.py
    python _benchmarks/plot_speed_benchmark.py --save speed.png
    python _benchmarks/plot_speed_benchmark.py --group-by provider
    python _benchmarks/plot_speed_benchmark.py --metric symbols_s
    python _benchmarks/plot_speed_benchmark.py --x ts
"""

import argparse
import csv
import os
import sys
from collections import defaultdict
from pathlib import Path

sys.dont_write_bytecode = True

import matplotlib
import matplotlib.pyplot as plt


def _num(v, default=0.0):
    try:
        if v is None or v == "":
            return default
        return float(v)
    except Exception:
        return default


def _int(v, default=0):
    try:
        if v is None or v == "":
            return default
        return int(float(v))
    except Exception:
        return default


def _looks_like_header(row):
    return row and row[0] == "ts" and any(c in row for c in ("tok_s", "symbols_s", "chars_s"))


def load_history(path: Path):
    """Return (meta, rows), accepting old and new CSV layouts."""
    meta = {}
    rows = []
    with open(path, newline="", encoding="utf-8", errors="replace") as f:
        raw_rows = list(csv.reader(f))

    header = None
    pending_old_meta = []
    old_header = [
        "ts", "peak_ctx", "gen_tokens", "prefill_tokens", "t_decode_ms", "tok_s",
        "chars_s", "chars_per_tok", "prompt_chars", "prompt_tokens", "ctx",
        "gpu_layers", "quant", "reasoning",
    ]

    for raw in raw_rows:
        if not raw or all(not c.strip() for c in raw):
            continue
        if raw[0].startswith("#"):
            key = raw[0][1:].strip()
            if len(raw) > 1:
                meta[key] = raw[1].strip()
            continue
        if _looks_like_header(raw):
            header = raw
            continue
        if header is None:
            if raw[0] == "ts" or raw[0].startswith("ts"):
                header = old_header
                continue
            if len(raw) == 1 and len(pending_old_meta) < 6:
                pending_old_meta.append(raw[0])
                continue
            header = old_header
        if len(raw) < len(header):
            raw = raw + [""] * (len(header) - len(raw))
        d = dict(zip(header, raw))
        if "provider" not in d:
            d["provider"] = pending_old_meta[2] if len(pending_old_meta) > 2 else meta.get("provider", "unknown")
        if "model" not in d:
            d["model"] = pending_old_meta[0] if pending_old_meta else meta.get("model", "unknown")
        if "symbols_s" not in d or d.get("symbols_s", "") == "":
            d["symbols_s"] = d.get("chars_s", "0")
        if "chars_s" not in d or d.get("chars_s", "") == "":
            d["chars_s"] = d.get("symbols_s", "0")
        d_norm = {
            "ts": _int(d.get("ts")),
            "provider": d.get("provider") or "unknown",
            "model": d.get("model") or "unknown",
            "peak_ctx": _int(d.get("peak_ctx")),
            "gen_tokens": _int(d.get("gen_tokens")),
            "prefill_tokens": _int(d.get("prefill_tokens")),
            "t_decode_ms": _num(d.get("t_decode_ms")),
            "tok_s": _num(d.get("tok_s")),
            "symbols_s": _num(d.get("symbols_s", d.get("chars_s"))),
            "chars_s": _num(d.get("chars_s", d.get("symbols_s"))),
            "chars_per_tok": _num(d.get("chars_per_tok")),
            "prompt_chars": _int(d.get("prompt_chars")),
            "prompt_tokens": _int(d.get("prompt_tokens")),
            "ctx": _int(d.get("ctx")),
            "gpu_layers": _int(d.get("gpu_layers")),
            "quant": d.get("quant") or "unknown",
            "reasoning": str(d.get("reasoning", "false")).lower() in ("1", "true", "yes"),
            "kv_cache_type": d.get("kv_cache_type") or "",
            "flash_attn": str(d.get("flash_attn", "false")).lower() in ("1", "true", "yes"),
            "extra_stats": d.get("extra_stats") or "",
        }
        rows.append(d_norm)
    return meta, rows


def group_rows(rows, key):
    groups = defaultdict(list)
    for r in rows:
        groups[str(r.get(key, "unknown"))].append(r)
    return groups


def y_value(row, metric):
    if metric == "symbols_s":
        return row.get("symbols_s") or row.get("chars_s") or 0.0
    if metric == "chars_s":
        return row.get("chars_s") or row.get("symbols_s") or 0.0
    return row.get(metric, 0.0)


def _x_label(args_x):
    return {
        "peak_ctx": "peak context (tokens)",
        "ts": "time (epoch s)",
        "prompt_chars": "prompt chars",
        "prompt_tokens": "prompt tokens",
    }.get(args_x, args_x.replace("_", " "))


def _series_style(label, idx):
    palette = [
        "#1f77b4", "#ff7f0e", "#2ca02c", "#d62728", "#9467bd",
        "#8c564b", "#e377c2", "#7f7f7f", "#bcbd22", "#17becf",
    ]
    color = palette[idx % len(palette)]
    marker = ["o", "s", "^", "D", "v", "p", "*", "X", "P", "h"][idx % len(palette)]
    return color, marker


def _is_headless():
    try:
        backend = matplotlib.get_backend().lower()
        if "agg" in backend:
            return True
        if sys.platform != "win32":
            if not os.environ.get("DISPLAY") and not os.environ.get("WAYLAND_DISPLAY"):
                return True
    except Exception:
        pass
    return False


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--path", default="_benchmarks/speed_history.csv")
    ap.add_argument("--save")
    ap.add_argument(
        "--group-by",
        default="provider",
        choices=["provider", "model", "gpu_layers", "quant", "reasoning", "kv_cache_type", "flash_attn"],
    )
    ap.add_argument("--metric", default="both", choices=["both", "tok_s", "symbols_s", "chars_s"])
    ap.add_argument("--x", default="peak_ctx", choices=["peak_ctx", "ts", "prompt_chars", "prompt_tokens"])
    ap.add_argument("--no-line", action="store_true", help="disable connecting lines between points")
    args = ap.parse_args()

    script_dir = Path(__file__).resolve().parent
    default_path = script_dir / "speed_history.csv"
    path = Path(args.path) if args.path != "_benchmarks/speed_history.csv" else default_path
    if not path.exists():
        print(f"no data at {path}")
        sys.exit(1)

    _meta, rows = load_history(path)
    rows = [r for r in rows if r.get(args.x, 0) or args.x == "ts"]
    if not rows:
        print(f"no plottable rows in {path}")
        sys.exit(1)

    metrics = ["tok_s", "symbols_s"] if args.metric == "both" else [args.metric]
    fig, axes = plt.subplots(len(metrics), 1, figsize=(12, 5.5 * len(metrics)), sharex=True)
    if len(metrics) == 1:
        axes = [axes]

    groups = group_rows(rows, args.group_by)
    for ax_idx, (ax, metric) in enumerate(zip(axes, metrics)):
        has_any = False
        for group_idx, (label, pts) in enumerate(groups.items()):
            pts = sorted(pts, key=lambda r: r.get(args.x, 0))
            xs = [p.get(args.x, 0) for p in pts]
            ys = [y_value(p, metric) for p in pts]

            if metric == "tok_s" and not any(y > 0 for y in ys):
                continue
            has_any = True

            color, marker = _series_style(label, group_idx)
            if len(xs) == 1:
                ax.scatter(xs, ys, s=90, alpha=0.9, color=color, marker=marker, zorder=3, label=label)
                ax.annotate(
                    f"{ys[0]:.2f}",
                    (xs[0], ys[0]),
                    textcoords="offset points",
                    xytext=(8, 6),
                    fontsize=8,
                    color=color,
                )
            else:
                ax.scatter(xs, ys, s=30, alpha=0.75, color=color, marker=marker, zorder=3, label=label)
                if not args.no_line:
                    ax.plot(xs, ys, color=color, alpha=0.35, linewidth=1.2, zorder=2)

            if len(pts) == 1:
                p = pts[0]
                detail = []
                if p.get("model") and p["model"] != "unknown":
                    detail.append(p["model"])
                if p.get("quant") and p["quant"] != "unknown":
                    detail.append(p["quant"])
                if detail:
                    ax.annotate(
                        "\n".join(detail),
                        (xs[0], ys[0]),
                        textcoords="offset points",
                        xytext=(8, -14),
                        fontsize=7,
                        color=color,
                        alpha=0.85,
                    )

        if not has_any:
            continue

        ylabel = "symbols/s" if metric in ("symbols_s", "chars_s") else "tok/s"
        ax.set_ylabel(ylabel)
        ax.grid(True, alpha=0.25, linestyle="--", linewidth=0.5)
        ax.legend(fontsize=8, loc="best", framealpha=0.6)

    axes[-1].set_xlabel(_x_label(args.x))
    fig.suptitle(f"Generation speed ({args.metric}) grouped by {args.group_by}", fontsize=13, fontweight="bold")
    plt.tight_layout()

    save_target = args.save
    if not save_target:
        if _is_headless():
            save_target = str(script_dir / "speed_history.png")

    if save_target:
        Path(save_target).parent.mkdir(parents=True, exist_ok=True)
        plt.savefig(save_target, dpi=150)
        print(f"saved -> {save_target}")
    else:
        plt.show()


if __name__ == "__main__":
    main()
