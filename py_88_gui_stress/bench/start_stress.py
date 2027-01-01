"""
Stress Test runner — exercises Phase 1 (load doc), Phase 2 (append to blocks),
Phase 3 (delete from blocks), and correctness verification on any backend.

Port of js/js/app.js → runStressTestSystem() with the real pitfalls documented
in PORTING_PLAN.md avoided.
"""

from __future__ import annotations
import time
from typing import Any

from bench.stress_content import build_stress_content, build_expected_block_bodies
from bench.stress_scenario import build_full_scenario, StressScenario, RefModel


def _settle(b) -> None:
    if hasattr(b, "pump") and b.pump is not None:
        while b.pump.depth:
            b.pump.drain()


def run_stress_test(kind: str, make_backend, scale: int, per_token: int = 4) -> dict:
    """
    Run the 3-phase Stress Test on a single backend.

    Parameters
    ----------
    kind : str
        Backend kind, e.g. "piece" or "slot" — passed to make_backend.
    make_backend : callable(str) -> backend
        Factory that returns a fresh backend with .reset()/.text()/.scan()/.apply_edit().
    scale : int (1-5)
        Workload scale multiplier.
    per_token : int
        Ignored for Phase 1 (uses backend.reset()), but kept for API
        compatibility with JS. Phase 2/3 use the real edit pipeline.

    Returns
    -------
    dict with phase timing, edit counts, and correctness details.
    """
    b = make_backend(kind)
    b.reset("")

    content = build_stress_content(scale)

    m = {
        "kind": kind,
        "name": getattr(b, "name", kind),
        "phase1": {"wall": 0, "frames": [], "charsDelivered": 0},
        "phase2": {"wall": 0, "frames": [], "edits": 0},
        "phase3": {"wall": 0, "frames": [], "deletes": 0},
        "totalWall": 0,
        "correctness": {"pass": False, "charsTotal": 0, "charsDiff": 0, "details": []},
        "blocksBefore": 0,
        "blocksAfter": 0,
    }

    overall_t0 = time.perf_counter()

    # ── Phase 1: Load document + settle ──
    t1 = time.perf_counter()
    b.reset(content.phase1)
    _settle(b)

    # Re-scan to make sure blocks are detected (PieceBackend scans lazily)
    blocks = b.scan()

    m["phase1"]["wall"] = (time.perf_counter() - t1) * 1000
    m["phase1"]["charsDelivered"] = len(content.phase1)

    # ── Sync: source editor (in CLI, just the backend text) ──
    blocks = b.scan()
    m["blocksBefore"] = len(blocks)

    # ── Phase 2: Type into each block (append at body_end) ──
    t2 = time.perf_counter()
    for i in range(min(len(content.block_edits), len(blocks))):
        # Re-scan so positions are fresh after previous block edit shifted everything
        blocks = b.scan()
        if i >= len(blocks):
            break
        f_start = time.perf_counter()
        b.apply_edit({"start": blocks[i].body_end, "end": blocks[i].body_end, "inserted": content.block_edits[i]})
        _settle(b)
        m["phase2"]["frames"].append((time.perf_counter() - f_start) * 1000)
        m["phase2"]["edits"] += 1
    m["phase2"]["wall"] = (time.perf_counter() - t2) * 1000

    # ── Re-scan blocks after Phase 2 before Phase 3 ──
    blocks = b.scan()

    # ── Phase 3: Delete text from blocks ──
    t3 = time.perf_counter()
    for i in range(min(len(content.deletes), len(blocks))):
        # Re-scan so positions are fresh after prior delete shifted everything
        blocks = b.scan()
        del_ = content.deletes[i]
        if del_ is None:
            continue
        if i >= len(blocks):
            break
        f_start = time.perf_counter()
        abs_start = blocks[i].body_start + del_[0]
        abs_end = blocks[i].body_start + del_[1]
        b.apply_edit({"start": abs_start, "end": abs_end, "inserted": ""})
        _settle(b)
        m["phase3"]["frames"].append((time.perf_counter() - f_start) * 1000)
        m["phase3"]["deletes"] += 1
    m["phase3"]["wall"] = (time.perf_counter() - t3) * 1000

    m["totalWall"] = (time.perf_counter() - overall_t0) * 1000
    m["blocksAfter"] = len(b.scan())

    # ── Verify correctness ──
    actual_full = b.text()
    expected_full = content.expected

    # Full text comparison
    max_compare = min(len(actual_full), len(expected_full))
    diff_pos = -1
    for i in range(max_compare):
        if actual_full[i] != expected_full[i]:
            diff_pos = i
            break

    if diff_pos == -1 and len(actual_full) == len(expected_full):
        m["correctness"]["details"].append("Full document text: ✓ PASS (exact match)")
    else:
        if diff_pos == -1:
            diff_pos = max_compare
        actual_snippet = actual_full[diff_pos:min(diff_pos + 60, len(actual_full))]
        expected_snippet = expected_full[diff_pos:min(diff_pos + 60, len(expected_full))]
        m["correctness"]["details"].append(f"Full document text: ✗ FAIL at pos {diff_pos}")
        m["correctness"]["details"].append(f"  expected: {repr(expected_snippet)}")
        m["correctness"]["details"].append(f"  actual:   {repr(actual_snippet)}")
        m["correctness"]["charsDiff"] = abs(len(actual_full) - len(expected_full))

    # Block-by-block verification
    actual_blocks = b.scan()
    expected_bodies = build_expected_block_bodies(content)
    for i in range(max(len(expected_bodies), len(actual_blocks))):
        if i >= len(expected_bodies):
            m["correctness"]["details"].append(f"Block {i + 1}: EXTRA (unexpected block)")
            continue
        if i >= len(actual_blocks):
            m["correctness"]["details"].append(f"Block {i + 1}: MISSING (expected body)")
            continue
        exp_body = expected_bodies[i]
        act_body = actual_full[actual_blocks[i].body_start:actual_blocks[i].body_end]
        if act_body == exp_body:
            m["correctness"]["details"].append(f"Block {i + 1} body: ✓ PASS")
        else:
            b_diff = -1
            for j in range(min(len(act_body), len(exp_body))):
                if act_body[j] != exp_body[j]:
                    b_diff = j
                    break
            if b_diff == -1 and len(act_body) != len(exp_body):
                b_diff = min(len(act_body), len(exp_body))
            e_s = exp_body[max(0, (b_diff or 0) - 5):min(len(exp_body), (b_diff or 0) + 45)]
            a_s = act_body[max(0, (b_diff or 0) - 5):min(len(act_body), (b_diff or 0) + 45)]
            m["correctness"]["details"].append(
                f"Block {i + 1} body: ✗ FAIL at {b_diff or 'len'} "
                f"expected={repr(e_s)} got={repr(a_s)}"
            )

    if len(expected_bodies) == len(actual_blocks):
        m["correctness"]["details"].append(f"Block count: ✓ PASS ({len(expected_bodies)})")
    else:
        m["correctness"]["details"].append(
            f"Block count: ✗ FAIL expected {len(expected_bodies)} got {len(actual_blocks)}"
        )

    m["correctness"]["charsTotal"] = len(expected_full)
    m["correctness"]["pass"] = all("✓" in d for d in m["correctness"]["details"])

    return m


def format_stress_result(m: dict) -> str:
    """Format a stress test result dict — matches JS formatStressResult."""
    if not m:
        return "\nERROR: stress test did not return a result\n"

    def percentile(arr, q):
        if not arr:
            return 0.0
        sorted_arr = sorted(arr)
        idx = min(len(sorted_arr) - 1, int(q * len(sorted_arr)))
        return sorted_arr[idx]

    phase1_frames = m.get("phase1", {}).get("frames", [])
    phase2_frames = m.get("phase2", {}).get("frames", [])
    phase3_frames = m.get("phase3", {}).get("frames", [])

    phase1_jank = sum(1 for f in phase1_frames if f > 16.7)
    phase2_jank = sum(1 for f in phase2_frames if f > 16.7)
    phase3_jank = sum(1 for f in phase3_frames if f > 16.7)

    lines = [f"\n[{m['name']}]"]
    lines.append(f"  total wall    : {m['totalWall']:.1f} ms")
    lines.append("")
    lines.append("  ── Phase 1: LLM Stream → Source ──")
    lines.append(f"    wall        : {m['phase1']['wall']:.1f} ms")
    lines.append(f"    chars       : {m['phase1']['charsDelivered']}")
    lines.append(f"    frames      : {len(phase1_frames)}")
    lines.append(f"    med frame   : {percentile(phase1_frames, 0.5):.2f} ms")
    lines.append(f"    p95 frame   : {percentile(phase1_frames, 0.95):.2f} ms")
    max_p1 = percentile(phase1_frames, 1)
    lines.append(f"    max frame   : {max_p1:.2f} ms{' (warn)' if max_p1 > 50 else ''}")
    lines.append(f"    janky >16.7 : {phase1_jank}")
    lines.append("")
    lines.append("  ── Phase 2: Type into blocks ──")
    lines.append(f"    wall        : {m['phase2']['wall']:.1f} ms")
    lines.append(f"    edits       : {m['phase2']['edits']}")
    lines.append(f"    med frame   : {percentile(phase2_frames, 0.5):.2f} ms")
    lines.append(f"    p95 frame   : {percentile(phase2_frames, 0.95):.2f} ms")
    max_p2 = percentile(phase2_frames, 1)
    lines.append(f"    max frame   : {max_p2:.2f} ms{' (warn)' if max_p2 > 50 else ''}")
    lines.append(f"    janky >16.7 : {phase2_jank}")
    lines.append("")
    lines.append("  ── Phase 3: Delete text ──")
    lines.append(f"    wall        : {m['phase3']['wall']:.1f} ms")
    lines.append(f"    deletes     : {m['phase3']['deletes']}")
    lines.append(f"    med frame   : {percentile(phase3_frames, 0.5):.2f} ms")
    lines.append(f"    p95 frame   : {percentile(phase3_frames, 0.95):.2f} ms")
    max_p3 = percentile(phase3_frames, 1)
    lines.append(f"    max frame   : {max_p3:.2f} ms{' (warn)' if max_p3 > 50 else ''}")
    lines.append(f"    janky >16.7 : {phase3_jank}")
    lines.append("")
    lines.append("  ── Correctness ──")
    corr = m.get("correctness", {})
    status_text = "✓ ALL PASS" if corr.get("pass") else "✗ FAILURES"
    lines.append(f"    status      : {status_text}")
    lines.append(f"    total chars : {corr.get('charsTotal', 0)}")
    if corr.get("charsDiff", 0) > 0:
        lines.append(f"    chars diff  : {corr['charsDiff']}")
    lines.append("    details     :")
    for d in corr.get("details", []):
        lines.append(f"      {d}")

    return "\n".join(lines)
