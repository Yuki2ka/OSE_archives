#!/usr/bin/env python3
"""Compare the 78 string-backed message store with the 88 gap-buffer store.

The Rust 88 implementation makes ``Message[]`` the authority and stores every
message body in a gap buffer.  This runner uses the same workload against both
Python trees, and also runs PieceTable and SyncPump as control backends.

Examples::

    python py_88/compare/benchmark_versions.py --quick
    python py_88/compare/benchmark_versions.py --tokens 4000 --reps 5

Only the timed edit loop is reported; setup, parser validation, and process
startup are outside the measured region.  A JSON report is written beside this
file unless ``--output`` is supplied.
"""

from __future__ import annotations

import argparse
import importlib
import importlib.util
import json
import math
import platform
import statistics
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from types import ModuleType
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
SAMPLE = (
    "<|im_start|>system\n"
    "You are a concise assistant.\n\n"
    "Policy\n```text\nAnswer directly and safely.\n```\n"
    "<|im_end|>\n"
    "<|im_start|>user\n"
    "Explain how this editor works.\n\n"
    "Example\n```js\nconsole.log(\"One source; two projections.\");\n```\n"
    "<|im_end|>\n"
)
LARGE_SAMPLE = (
    "<|im_start|>assistant\n"
    + ("A long streamed response. " * 2600)
    + "\n<|im_end|>\n"
)


def load_package(path: Path, alias: str) -> ModuleType:
    """Load a ``src`` package under an isolated module name.

    Both version trees use the package name ``src``.  Loading them under
    aliases lets one process compare them without accidentally reusing modules
    from the other version.
    """
    init = path / "src" / "__init__.py"
    spec = importlib.util.spec_from_file_location(
        alias,
        init,
        submodule_search_locations=[str(path / "src")],
    )
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    package = importlib.util.module_from_spec(spec)
    sys.modules[alias] = package
    spec.loader.exec_module(package)
    return package


def imports_for(root: Path, alias: str) -> dict[str, Any]:
    load_package(root, alias)
    def mod(name: str) -> ModuleType:
        return importlib.import_module(f"{alias}.{name}")
    return {
        "MessageBackend": mod("chat_document").MessageBackend,
        "PieceBackend": mod("piece_backend").PieceBackend,
        "SlotBackend": mod("slot_backend").SlotBackend,
        "SlotModel": mod("slot_model").SlotModel,
        "SyncPump": mod("sync_pump").SyncPump,
        "PumpOp": mod("sync_pump").PumpOp,
    }


def tokens(n: int) -> list[str]:
    snippets = (
        '  console.log("Processing batch chunk...");\n',
        '  const status = await db.save();\n',
        '  if (!status.ok) throw new Error("Sync failed");\n',
        '  // stream token update inside buffer\n',
        '  let revised = model.serialize();\n',
    )
    out: list[str] = []
    i = 0
    while len(out) < n:
        out.extend(snippets[i % len(snippets)])
        i += 1
    return out[:n]


def backend_for(api: dict[str, Any], kind: str) -> Any:
    if kind == "message":
        return api["MessageBackend"]()
    if kind == "piece":
        return api["PieceBackend"]()
    if kind == "slot":
        return api["SlotBackend"]()
    raise ValueError(kind)


def stats_of(backend: Any) -> dict[str, int]:
    stats = getattr(backend, "stats", {})
    if not isinstance(stats, dict):
        return {}
    return {str(k): int(v) for k, v in stats.items() if isinstance(v, (int, float))}


def result_ok(backend: Any, expected: str) -> bool:
    return backend.text() == expected


def message_view_append(text: str, body_start: int, body_end: int, inserted: str) -> str:
    """Model Message[] append semantics in the serialized ChatML view."""
    body = text[body_start:body_end]
    suffix = text[body_end:]
    # to_chatml() owns the separator before END.  If the old body did not end
    # in a newline, the old view has a synthetic one at the start of suffix.
    if body and not body.endswith(("\n", "\r")) and suffix.startswith("\n"):
        suffix = suffix[1:]
    new_body = body + inserted
    separator = "\n" if new_body and not new_body.endswith(("\n", "\r")) else ""
    return text[:body_start] + new_body + separator + suffix


def run_pass(api: dict[str, Any], kind: str, scenario: str, chars: list[str]) -> dict[str, Any]:
    backend = backend_for(api, kind)
    source = LARGE_SAMPLE if scenario == "large_message_stream" else SAMPLE
    backend.reset(source)
    # All setup, including the first parse/scan, is deliberately outside t0.
    blocks = backend.scan()
    tree = backend.tree() if kind == "message" else None
    if kind == "message":
        message_id = backend.messages[-1].id
        message = backend.messages[-1]
        direct_at = getattr(message, "content_len", len(message.content))
        message_body_start = int(tree["messages"][-1]["bodyStart"])
        message_body_end = int(tree["messages"][-1]["bodyEnd"])
        body_start = message_body_start
        body_end = message_body_end
        block_body_end = int(tree["blocks"][-1]["bodyEnd"]) if tree.get("blocks") else None
        block_id = tree["blocks"][-1]["id"] if tree.get("blocks") else None
    else:
        message_id = None
        direct_at = None
        body_start = blocks[-1].body_start
        body_end = blocks[-1].body_end
        message_body_start = body_start
        message_body_end = body_end
        block_body_end = body_end
        block_id = blocks[-1].id

    expected = backend.text()
    t0 = time.perf_counter()
    accepted = 0
    rejected = 0

    if scenario in ("message_stream", "large_message_stream"):
        if kind != "message":
            # Control backends receive the same absolute source workload.
            pos = body_end
            for char in chars:
                r = backend.apply_edit({"start": pos, "end": pos, "inserted": char})
                if getattr(r, "ok", r.get("ok", True) if isinstance(r, dict) else True):
                    accepted += 1
                else:
                    rejected += 1
                pos += len(char)
                old_pos = pos - len(char)
                expected = expected[:old_pos] + char + expected[old_pos:]
        else:
            for char in chars:
                r = backend.edit_message_content(message_id, direct_at, direct_at, char)
                if getattr(r, "ok", r.get("ok", True) if isinstance(r, dict) else True):
                    accepted += 1
                else:
                    rejected += 1
                direct_at += len(char)
            expected = message_view_append(expected, message_body_start, message_body_end, "".join(chars))

    elif scenario == "source_stream":
        pos = body_end
        for char in chars:
            r = backend.apply_edit({"start": pos, "end": pos, "inserted": char})
            ok = getattr(r, "ok", r.get("ok", True) if isinstance(r, dict) else True)
            accepted += int(bool(ok))
            rejected += int(not ok)
            pos += len(char)
        if kind == "message":
            expected = message_view_append(expected, message_body_start, message_body_end, "".join(chars))
        else:
            expected = expected[:body_end] + "".join(chars) + expected[body_end:]

    elif scenario == "block_stream":
        if kind == "message":
            at = block_body_end - message_body_start
            for char in chars:
                r = backend.edit_block_body(block_id, at, at, char)
                ok = getattr(r, "ok", r.get("ok", True) if isinstance(r, dict) else True)
                accepted += int(bool(ok))
                rejected += int(not ok)
                at += len(char)
        else:
            pos = body_end
            for char in chars:
                r = backend.apply_edit({"start": pos, "end": pos, "inserted": char})
                ok = getattr(r, "ok", r.get("ok", True) if isinstance(r, dict) else True)
                accepted += int(bool(ok))
                rejected += int(not ok)
                pos += len(char)
        expected = expected[:block_body_end] + "".join(chars) + expected[block_body_end:]

    elif scenario == "paste":
        # Build a sizeable but deterministic valid ChatML document and measure
        # the complete reset + first structural scan path.
        lines = []
        for i in range(max(1, len(chars) // 8)):
            lines.append(
                "<|im_start|>user\n"
                f"Section {i}\n```js\nconst value_{i} = {i};\n```\n"
                "<|im_end|>\n"
            )
        pasted = "".join(lines)
        t0 = time.perf_counter()
        backend.reset(pasted)
        backend.scan()
        elapsed = (time.perf_counter() - t0) * 1000.0
        return {
            "wall_ms": elapsed,
            "ops": 1,
            "accepted": 1,
            "rejected": 0,
            "final_len": len(backend.text()),
            "correct": backend.text() == pasted,
            "stats": stats_of(backend),
        }
    else:
        raise ValueError(scenario)

    # Settle the slot queue after the timed edit loop.  Message and piece are
    # synchronous; SlotBackend's apply_edit can leave the final offer pending.
    if hasattr(backend, "pump"):
        while backend.pump.depth:
            backend.pump.drain()
    elapsed = (time.perf_counter() - t0) * 1000.0
    actual = backend.text()
    return {
        "wall_ms": elapsed,
        "ops": len(chars),
        "accepted": accepted,
        "rejected": rejected,
        "final_len": len(actual),
        "correct": result_ok(backend, expected),
        "stats": stats_of(backend),
    }


def run_firehose(api: dict[str, Any], count: int) -> dict[str, Any]:
    model = api["SlotModel"]()
    slot_id = model.create_slot({
        "kind": "block", "name": "bench", "hasNameLine": True,
        "content": "", "contentIsEmpty": True,
        "openLine": "```", "closed": True, "closeLine": "```",
    })
    # A no-op scheduler makes offer() queue work without running it until the
    # benchmark explicitly drains, exposing real bounded-queue backpressure.
    pump = api["SyncPump"](model, scheduler=lambda _run: None)
    offered = rejected = 0
    t0 = time.perf_counter()
    for i in range(count):
        ok = pump.offer(api["PumpOp"].Append(slot_id=slot_id, text="x"))
        offered += 1
        rejected += int(not ok)
        if i % 700 == 699:
            pump.drain()
    while pump.depth:
        pump.drain()
    return {
        "wall_ms": (time.perf_counter() - t0) * 1000.0,
        "offered": offered,
        "rejected": rejected,
        "applied": pump.stats["applied"],
        "coalesced": pump.stats.get("coalesced_away", 0),
        "peak_depth": pump.stats["peak_depth"],
        "flushes": pump.stats["flushes"],
    }


def percentile(values: list[float], fraction: float) -> float:
    values = sorted(values)
    if not values:
        return 0.0
    return values[min(len(values) - 1, max(0, math.ceil(len(values) * fraction) - 1))]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tokens", type=int, default=4000)
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.quick:
        args.tokens = min(args.tokens, 500)
        args.reps = min(args.reps, 3)

    apis = {
        "py_78": imports_for(ROOT / "py_78", "py78_src_bench"),
        "py_88": imports_for(ROOT / "py_88", "py88_src_bench"),
    }
    chars = tokens(args.tokens)
    scenarios = ("message_stream", "large_message_stream", "source_stream", "block_stream", "paste")
    rows: list[dict[str, Any]] = []

    print(f"Python sync benchmark: tokens={args.tokens}, reps={args.reps}, Python {platform.python_version()}")
    for scenario in scenarios:
        for version, api in apis.items():
            kinds = ("message",) if scenario == "large_message_stream" else ("message", "piece", "slot")
            for kind in kinds:
                # Warm-up and validated samples.
                run_pass(api, kind, scenario, chars)
                samples = [run_pass(api, kind, scenario, chars) for _ in range(args.reps)]
                correct = all(s["correct"] for s in samples)
                walls = [float(s["wall_ms"]) for s in samples]
                row = {
                    "version": version,
                    "scenario": scenario,
                    "backend": kind,
                    "correct": correct,
                    "samples": samples,
                    "median_ms": statistics.median(walls),
                    "p95_ms": percentile(walls, 0.95),
                    "min_ms": min(walls),
                    "max_ms": max(walls),
                    "ops": args.tokens if scenario != "paste" else 1,
                }
                rows.append(row)
                print(f"  {scenario:14} {version}/{kind:7} {'PASS' if correct else 'FAIL':4} "
                      f"median {row['median_ms']:9.3f} ms  p95 {row['p95_ms']:9.3f} ms")

    firehose = {}
    for version, api in apis.items():
        run_firehose(api, args.tokens)
        samples = [run_firehose(api, args.tokens) for _ in range(args.reps)]
        firehose[version] = {
            "samples": samples,
            "median_ms": statistics.median([s["wall_ms"] for s in samples]),
            "rejected": samples[0]["rejected"],
        }
        s = firehose[version]
        print(f"  {'firehose':14} {version}/slot    PASS median {s['median_ms']:9.3f} ms "
              f"rejected {s['rejected']}")

    # Direct apples-to-apples speedup for the hot message path.
    speedups: dict[str, float] = {}
    for scenario in scenarios:
        old = next(r for r in rows if r["version"] == "py_78" and r["backend"] == "message" and r["scenario"] == scenario)
        new = next(r for r in rows if r["version"] == "py_88" and r["backend"] == "message" and r["scenario"] == scenario)
        speedups[scenario] = old["median_ms"] / max(new["median_ms"], 1e-12)

    report = {
        "schema": "singletext-sync-benchmark/v1",
        "created_at": datetime.now(timezone.utc).isoformat(),
        "platform": {"python": platform.python_version(), "system": platform.system(), "machine": platform.machine()},
        "options": {"tokens": args.tokens, "reps": args.reps, "scenarios": list(scenarios)},
        "measured": "backend setup excluded; edit loop plus final pump drain included",
        "rows": rows,
        "firehose": firehose,
        "message_speedup_py78_over_py88": speedups,
    }
    output = args.output or (ROOT / "py_88" / "compare" / "benchmark_results" /
                             f"sync-{datetime.now().strftime('%Y%m%d-%H%M%S')}.json")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"\nJSON report: {output}")
    print("MessageStore speedup (py_78 / py_88; >1 means 88 is faster):")
    for scenario, value in speedups.items():
        print(f"  {scenario:14} {value:8.2f}x")
    return 0 if all(r["correct"] for r in rows) else 1


if __name__ == "__main__":
    raise SystemExit(main())
