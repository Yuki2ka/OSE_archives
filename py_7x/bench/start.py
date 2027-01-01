#!/usr/bin/env python3
"""
Backend + system benchmark — mirrors js/bench/start.js output format exactly.

Usage:
  python bench/start.py --tokens 4000 --scenario all
  python bench/start.py --tokens 500 --scenario typing
  python bench/start.py --all                    # both backend + system
  python bench/start.py --system --sys-chars 3000 --sys-batch 4
  python bench/start.py --stress --scale 2       # stress test on both backends
"""

import json
import time
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from src.slot_backend import SlotBackend, SlotModel, SyncPump
from src.piece_backend import PieceBackend
from bench.run_stress import run_stress_test, format_stress_result

SAMPLE = (
    "# SingleText demo\n"
    "\n"
    "Overview\n"
    "```\n"
    "Type here. Each edit is patched into the shared document without reparsing.\n"
    "```\n"
    "\n"
    "Performance notes\n"
    "```\n"
    "The source and block editors are projections over one swappable sync backend.\n"
    "Toggle the backend in the top bar to compare direct vs pumped sync.\n"
    "```\n"
    "\n"
    "```\n"
    "This block is unnamed because a blank line sits before its opening fence.\n"
    "```\n"
)


# ──────────────────────── token builder ───────────────────────────────────────

def build_tokens(token_count: int) -> list[str]:
    """Build a character-level token list from realistic code snippets."""
    snippets = [
        '  console.log("Processing batch chunk...");\n',
        '  const status = await db.save();\n',
        '  if (!status.ok) throw new Error("Sync failed");\n',
        '  // stream token update inside buffer\n',
        '  let revised = model.serialize();\n',
        '  return revised;\n',
    ]
    tokens: list[str] = []
    si = 0
    while len(tokens) < token_count:
        for ch in snippets[si % len(snippets)]:
            tokens.append(ch)
            if len(tokens) >= token_count:
                break
        si += 1
    return tokens


# ──────────────────────── backend helpers ─────────────────────────────────────

def make_backend(kind: str):
    """Create a fresh backend of the requested kind."""
    return SlotBackend() if kind == "slot" else PieceBackend()


def settle_backend(b) -> None:
    """Drain any queued work so the timed region includes real CPU work."""
    if hasattr(b, "pump") and b.pump is not None:
        while b.pump.depth:
            b.pump.drain()


# ──────────────────────── backend micro-benchmarks ────────────────────────────

def measure_pass(kind: str, scenario: str, tokens: list[str]) -> dict:
    """One measured pass: apply every token synchronously, settle, return stats."""
    b = make_backend(kind)
    b.reset(SAMPLE)

    producers = 5 if scenario == "llm5" else 1
    blocks = b.scan()
    offs: list[int] = []
    for p in range(producers):
        blk = blocks[p] if p < len(blocks) else None
        offs.append(blk.body_end if blk else len(b.text()))

    ops = 0
    offer_false = 0
    t0 = time.perf_counter()

    def _apply_edit(off: int, ch: str) -> bool:
        nonlocal ops, offer_false
        r = b.apply_edit({"start": off, "end": off, "inserted": ch})
        ops += 1
        if isinstance(r, dict):
            return r.get("ok", True)
        return getattr(r, "ok", True)

    if scenario == "firehose":
        off = offs[0]
        for i in range(len(tokens)):
            if not _apply_edit(off, tokens[i]):
                offer_false += 1
        settle_backend(b)
    elif scenario == "llm5":
        for i in range(len(tokens)):
            off = offs[i % producers]
            if not _apply_edit(off, tokens[i]):
                offer_false += 1
        settle_backend(b)
    else:
        off = offs[0]
        for i in range(len(tokens)):
            if not _apply_edit(off, tokens[i]):
                offer_false += 1
        settle_backend(b)

    wall = time.perf_counter() - t0
    stats = b.stats if hasattr(b, "stats") else {}

    return {
        "scenario": scenario,
        "backend": b.name,
        "wall_ms": wall * 1000,
        "ops": ops,
        "applied": stats.get("applied", 0),
        "dropped": stats.get("dropped", 0),
        "coalesced": stats.get("coalesced", stats.get("coalesced_away", 0)),
        "final_len": len(b.text()),
        "offer_false": offer_false if offer_false else None,
    }


def run_scenario_on_backend(kind: str, scenario: str, tokens: list[str]) -> dict:
    """Run a scenario 5×, discard warm-up, return best with avg-derived ops/ms."""
    reps = 5
    measure_pass(kind, scenario, tokens)  # warm-up (discarded)

    best = None
    sum_wall = 0.0
    for _ in range(reps):
        res = measure_pass(kind, scenario, tokens)
        sum_wall += res["wall_ms"]
        if best is None or res["wall_ms"] < best["wall_ms"]:
            best = res

    avg_wall = sum_wall / reps
    best["ops_per_ms"] = best["ops"] / avg_wall if avg_wall > 0 else 0
    return best


def pump_backpressure_report(token_count: int) -> dict:
    """Directly stress a SyncPump to show real backpressure/coalescing."""
    from src.sync_pump import PumpOp

    model = SlotModel()
    slot_id = model.create_slot({
        "kind": "block",
        "name": "bench",
        "hasNameLine": True,
        "content": "",
        "contentIsEmpty": True,
        "openLine": "```",
        "closed": True,
        "closeLine": "```",
    })

    pending: list = [None]

    def scheduler(run):
        pending[0] = run

    pump = SyncPump(
        model,
        max_queue=512,
        max_queue_bytes=128 * 1024,
        max_batch_bytes=16 * 1024,
        scheduler=scheduler,
    )

    offered = 0
    rejected = 0
    t0 = time.perf_counter()

    for i in range(token_count):
        ok = pump.offer(PumpOp.Append(slot_id=slot_id, text="x"))
        offered += 1
        if not ok:
            rejected += 1
        if i % 700 == 699 and pending[0] is not None:
            r = pending[0]
            pending[0] = None
            r()

    while pump.depth:
        pump.drain()

    wall = (time.perf_counter() - t0) * 1000

    return {
        "name": "SyncPump (slot)",
        "offered": offered,
        "rejected": rejected,
        "applied": pump.stats["applied"],
        "coalesced": pump.stats["coalesced_away"],
        "peak_depth": pump.stats["peak_depth"],
        "flushes": pump.stats["flushes"],
        "wall_ms": wall,
    }


# ──────────────────────── system benchmarks ───────────────────────────────────

def build_big_markdown(approx_chars: int, block_count: int) -> str:
    """Build a large markdown document with several big fenced code blocks."""
    code_line = "const value = compute(items.map((x) => x.id)).reduce((a, b) => a + b, 0);\n"
    per_block = max(1, approx_chars // max(1, block_count) // len(code_line))
    parts: list[str] = []
    for b in range(block_count):
        parts.append(f"Section {b + 1} — generated module")
        parts.append("```")
        parts.append(f"// language: js — block {b + 1}")
        for i in range(per_block):
            parts.append(code_line.replace("value", f"v{b}_{i}").rstrip("\n"))
        parts.append("```")
        parts.append("")  # blank line between blocks
    return "\n".join(parts)


def run_stream_system(kind: str, total_chars: int, per_token: int) -> dict:
    """Stream: emit chars into first block body, measuring per-batch frame times."""
    b = make_backend(kind)
    b.reset(SAMPLE)
    blocks = b.scan()
    target = blocks[0] if blocks else None
    if not target:
        return {"kind": kind, "name": b.name, "error": "no block"}

    start_len = len(b.text())
    tokens = build_tokens(total_chars)
    frame_times: list[float] = []
    delivered = 0
    skipped_stale = 0
    t0 = time.perf_counter()

    while delivered < len(tokens):
        f_start = time.perf_counter()
        chunk_end = min(delivered + per_token, len(tokens))
        chunk = "".join(tokens[delivered:chunk_end])
        delivered = chunk_end

        # Re-resolve target each iteration (id may change on reconcile)
        live_blocks = b.scan()
        live_block = live_blocks[0] if live_blocks else None
        if not live_block or not getattr(live_block, "mapping_valid", True):
            skipped_stale += len(chunk)
            frame_times.append((time.perf_counter() - f_start) * 1000)
            continue

        body_end = live_block.body_end
        b.apply_edit({"start": body_end, "end": body_end, "inserted": chunk})
        settle_backend(b)
        frame_times.append((time.perf_counter() - f_start) * 1000)

    settle_backend(b)
    wall = (time.perf_counter() - t0) * 1000

    frame_times.sort()
    n = len(frame_times)
    p = lambda q: frame_times[min(n - 1, int(q * n))] if n else 0.0
    janky = sum(1 for x in frame_times if x > 16.7)
    grew = len(b.text()) - start_len
    lost = total_chars - grew

    return {
        "kind": kind,
        "name": b.name,
        "wall": wall,
        "tokens": len(tokens),
        "perToken": per_token,
        "frames": n,
        "charsPerSec": (total_chars / wall) * 1000 if wall > 0 else 0,
        "medFrame": p(0.5),
        "p95Frame": p(0.95),
        "maxFrame": frame_times[-1] if n else 0.0,
        "jankyFrames": janky,
        "offered": total_chars,
        "grew": grew,
        "lost": lost,
        "skippedStale": skipped_stale,
        "blocks": len(live_blocks) if 'live_blocks' in dir() else 0,
        "cards": len(b.scan()),
        "finalLen": len(b.text()),
    }


def run_paste_system(kind: str, approx_chars: int, block_count: int) -> dict:
    """Paste: load a big markdown document and measure parse + block derivation time."""
    b = make_backend(kind)
    b.reset("")

    doc = build_big_markdown(approx_chars, block_count)

    t0 = time.perf_counter()
    b.reset(doc)
    blocks = b.scan()
    settle_backend(b)
    wall = (time.perf_counter() - t0) * 1000

    return {
        "kind": kind,
        "name": b.name,
        "wall": wall,
        "timeToCards": wall,  # same in CLI — parse + scan is synchronous
        "docLen": len(doc),
        "blockCount": block_count,
        "blocks": len(blocks),
        "cards": len(blocks),
        "finalLen": len(b.text()),
    }


# ──────────────────────── formatting ──────────────────────────────────────────

def format_backend_result(res: dict) -> str:
    """Format a single backend benchmark result — matches JS output."""
    return "\n".join([
        f"[{res['backend']}]",
        f"  wall best: {res['wall_ms']:.2f} ms",
        f"  ops      : {res['ops']}",
        f"  ops/ms   : {res.get('ops_per_ms', 0):.1f}",
        f"  applied  : {res.get('applied', 0)}",
        f"  dropped  : {res.get('dropped', 0)}",
        f"  coalesced: {res.get('coalesced', 0)}",
        f"  finalLen : {res['final_len']}",
    ])


def format_backpressure(bp: dict) -> str:
    """Format pump backpressure report."""
    return "\n".join([
        "",
        "  SyncPump direct backpressure:",
        f"    offered: {bp['offered']}, rejected: {bp['rejected']}, applied: {bp['applied']}, "
        f"coalesced: {bp['coalesced']}, peak_depth: {bp['peak_depth']}, "
        f"flushes: {bp['flushes']}, wall: {bp['wall_ms']:.2f}ms",
        "    note: PieceTable has no queue, so it cannot reject; it applies every op synchronously.",
    ])


def format_stream(r: dict) -> str:
    """Format a stream system benchmark result."""
    if r.get("error"):
        return f"\n[{r['name']}] ERROR: {r['error']}\n"
    return "\n".join([
        f"[{r['name']}]",
        f"  total wall  : {r['wall']:.1f} ms",
        f"  throughput  : {r['charsPerSec']:.0f} chars/s",
        f"  frames      : {r['frames']} ({r['perToken']} chars/token)",
        f"  med frame   : {r['medFrame']:.2f} ms",
        f"  p95 frame   : {r['p95Frame']:.2f} ms",
        f"  max frame   : {r['maxFrame']:.2f} ms",
        f"  janky >16.7 : {r['jankyFrames']}",
        f"  offered/kept: {r['offered']}/{r['grew']}",
        f"  lost chars  : {r['lost']} (stale-skip {r['skippedStale']})",
        f"  blocks/cards: {r['blocks']}/{r['cards']}",
        f"  finalLen    : {r['finalLen']}",
        "",
    ])


def format_paste(r: dict) -> str:
    """Format a paste system benchmark result."""
    intact = r["finalLen"] == r["docLen"]
    ok = r["cards"] >= r["blockCount"]
    return "\n".join([
        f"[{r['name']}]",
        f"  time to cards: {r['timeToCards']:.1f} ms",
        f"  total wall   : {r['wall']:.1f} ms",
        f"  doc length   : {r['docLen']:,} chars",
        f"  applied len  : {r['finalLen']:,}",
        f"  blocks/cards : {r['blocks']}/{r['cards']} (expected {r['blockCount']})",
        "",
    ])


def compare_sys(a: dict, b: dict, key: str, label: str) -> str:
    """Comparison line for system benchmarks."""
    faster = a["name"] if a[key] <= b[key] else b["name"]
    ratio = max(a[key], b[key]) / max(1e-6, min(a[key], b[key]))
    return f"==> faster {label} : {faster}  ({ratio:.2f}x)"


# ──────────────────────── main ────────────────────────────────────────────────

def main():
    argv = sys.argv[1:]
    tokens = 4000
    scenario = "all"
    run_all = False
    run_backend = False
    run_system = False
    run_stress_flag = False
    stress_scale = 2
    stress_per_token = 4
    sys_chars = 3000
    sys_batch = 4
    output_dir = "benchmark_results"

    i = 0
    while i < len(argv):
        if argv[i] == "--tokens":
            i += 1
            tokens = int(argv[i])
        elif argv[i] == "--scenario":
            i += 1
            scenario = argv[i]
        elif argv[i] == "--all":
            run_all = True
        elif argv[i] == "--backend":
            run_backend = True
        elif argv[i] == "--system":
            run_system = True
        elif argv[i] == "--stress":
            run_stress_flag = True
        elif argv[i] == "--scale":
            i += 1
            stress_scale = int(argv[i])
        elif argv[i] == "--per-token":
            i += 1
            stress_per_token = int(argv[i])
        elif argv[i] == "--sys-chars":
            i += 1
            sys_chars = int(argv[i])
        elif argv[i] == "--sys-batch":
            i += 1
            sys_batch = int(argv[i])
        elif argv[i] == "--output":
            i += 1
            output_dir = argv[i]
        i += 1

    if run_all:
        run_backend = True
        run_system = True

    # Default to backend-only for backward compatibility
    if not run_backend and not run_system and not run_stress_flag:
        run_backend = True

    os.makedirs(output_dir, exist_ok=True)
    backend_results: list[dict] = []
    system_results: list[dict] = []

    # ── Backend micro-benchmarks ──
    if run_backend:
        scenarios = (
            ["typing", "llm1", "llm5", "firehose", "swap"]
            if scenario == "all"
            else [scenario]
        )

        for sc in scenarios:
            print(f"\n── Backend benchmark: {sc} ({tokens} tokens) ──")

            token_list = build_tokens(tokens)

            piece_res = run_scenario_on_backend("piece", sc, token_list)
            print(format_backend_result(piece_res))
            print()
            backend_results.append(piece_res)

            slot_res = run_scenario_on_backend("slot", sc, token_list)
            print(format_backend_result(slot_res))
            print()
            backend_results.append(slot_res)

            # Comparison
            faster = (
                piece_res["backend"]
                if piece_res["wall_ms"] < slot_res["wall_ms"]
                else slot_res["backend"]
            )
            ratio = max(piece_res["wall_ms"], slot_res["wall_ms"]) / max(
                1e-6, min(piece_res["wall_ms"], slot_res["wall_ms"])
            )
            print(f"==> faster wall : {faster} ({ratio:.2f}x)")

            if sc == "firehose":
                bp = pump_backpressure_report(tokens)
                print(format_backpressure(bp))

    # ── System benchmarks ──
    if run_system:
        workloads = [("stream", run_stream_system), ("paste", run_paste_system)]

        for wl_name, wl_fn in workloads:
            chars = sys_chars
            batch = sys_batch
            if wl_name == "paste":
                # For paste: sys_chars = doc size, sys_batch = block count
                chars = max(2000, sys_chars)
                batch = max(1, sys_batch)

            print(f"\n── System benchmark: {wl_name} ({chars} chars) ──")
            print(f"Running system \"{wl_name}\" on both backends through the real frontend...")

            pr = wl_fn("piece", chars, batch)
            sr = wl_fn("slot", chars, batch)

            if wl_name == "stream":
                print(format_stream(pr))
                print(format_stream(sr))
                if not pr.get("error") and not sr.get("error"):
                    print(compare_sys(pr, sr, "wall", "total wall"))
                    print(compare_sys(pr, sr, "maxFrame", "worst frame"))
                system_results.append(pr)
                system_results.append(sr)
            else:
                print(format_paste(pr))
                print(format_paste(sr))
                print(compare_sys(pr, sr, "timeToCards", "time to cards"))
                system_results.append(pr)
                system_results.append(sr)

    # ── Stress Test ──
    stress_results: list[dict] = []
    if run_stress_flag:
        print(f"\n── Stress Test: scale={stress_scale}, chars/token={stress_per_token} ──")
        print("Running stress test on both backends...")

        def _maker(kind):
            return SlotBackend() if kind == "slot" else PieceBackend()

        pr = run_stress_test("piece", _maker, stress_scale, stress_per_token)
        print(format_stress_result(pr))
        stress_results.append(pr)

        sr = run_stress_test("slot", _maker, stress_scale, stress_per_token)
        print(format_stress_result(sr))
        stress_results.append(sr)

        if pr and sr:
            faster_name = pr["name"] if pr["totalWall"] < sr["totalWall"] else sr["name"]
            ratio = max(pr["totalWall"], sr["totalWall"]) / max(1e-6, min(pr["totalWall"], sr["totalWall"]))
            pr_corr = "all-pass" if pr["correctness"]["pass"] else "FAIL"
            sr_corr = "all-pass" if sr["correctness"]["pass"] else "FAIL"
            print(f"\n==> faster total wall : {faster_name}  ({ratio:.2f}x)")
            print(f"==> PieceTable correctness: {pr_corr}  |  SyncPump correctness: {sr_corr}")

    # ── Summary ──
    if stress_results:
        all_pass = all(r["correctness"]["pass"] for r in stress_results)
        sum_lines = ["✓ ALL PASS" if all_pass else "✗ SOME FAILED"]
        for r in stress_results:
            sum_lines.append(f"  {r['name']}: {'✓ PASS' if r['correctness']['pass'] else '✗ FAIL'}"
                             f"  totalWall={r['totalWall']:.1f}ms")
        summary = "\n".join(sum_lines)
    elif backend_results:
        fastest = min(backend_results, key=lambda r: r["wall_ms"])
        summary = f"Fastest backend overall: {fastest['backend']}"
    else:
        summary = "No benchmarks run"

    timestamp = int(time.time())
    report = {
        "timestamp": str(timestamp),
        "hostname": os.uname().nodename if hasattr(os, "uname") else os.environ.get("COMPUTERNAME", "unknown"),
        "platform": f"{sys.platform}-{sys.version.split()[0]}",
        "backend_results": backend_results,
        "system_results": system_results,
        "stress_results": [{
            "name": r["name"],
            "totalWall_ms": r["totalWall"],
            "correctness_pass": r["correctness"]["pass"],
            "phase1_wall_ms": r["phase1"]["wall"],
            "phase2_wall_ms": r["phase2"]["wall"],
            "phase3_wall_ms": r["phase3"]["wall"],
            "blocks_before": r["blocksBefore"],
            "blocks_after": r["blocksAfter"],
        } for r in stress_results],
        "summary": summary,
    }

    out_path = os.path.join(output_dir, f"benchmark_{timestamp}.json")
    with open(out_path, "w") as f:
        json.dump(report, f, indent=2)

    print(f"\nJSON report saved to: {out_path}")
    print(f"\nSummary: {summary}")


if __name__ == "__main__":
    main()
