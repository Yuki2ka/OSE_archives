"""
build_stress_content(scale) and build_expected_block_bodies(content).

Pure functions — no backend dependency. Ported from js/js/app.js.
"""

from __future__ import annotations
from dataclasses import dataclass
from typing import Optional
import re


@dataclass
class StressContent:
    phase1: str
    block_edits: list[str]
    deletes: list[Optional[list[int]]]
    expected: str


def build_stress_content(scale: int = 1) -> StressContent:
    """
    Build a deterministic stress scenario.

    Returns StressContent with:
      .phase1      – text to load/stream (includes ``` fences)
      .block_edits – strings to append per-block in Phase 2
      .deletes     – [start, end] relative to each block body, or None
      .expected    – final full text after ALL phases (for correctness check)
    """
    scale = max(1, min(5, round(scale)))

    py_lines = [
        "def process(items):",
        "    result = [x for x in items if x.active]",
        "    return result",
    ]
    js_lines = [
        "const filtered = items",
        "    .filter(x => x.active)",
        "    .map(x => x.value);",
    ]
    rs_lines = [
        "fn filter_active(items: Vec<Item>) -> Vec<Item> {",
        "    items.into_iter()",
        "        .filter(|x| x.active)",
        "        .collect()",
        "}",
    ]

    tpl = [
        {
            "name": "Python review",
            "lines": py_lines,
            "edit": "\n# Phase 2: code approved — looks good to merge",
            "del": [0, 4],
        },
        {
            "name": "JavaScript review",
            "lines": js_lines,
            "edit": "\n// Phase 2: reviewed — no issues found",
            "del": None,
        },
        {
            "name": "Rust review",
            "lines": rs_lines,
            "edit": "\n// Phase 2: idiomatic — ready for production",
            "del": [3, 14],
        },
    ]

    # Phase 1: build the text to load/stream
    p1 = "# Stress Test — LLM Simulation\n\n"
    p1 += "## Code Review\n\nI will review your code across multiple languages.\n\n"

    expected = "# Stress Test — LLM Simulation\n\n"
    expected += "## Code Review\n\nI will review your code across multiple languages.\n\n"

    block_edits: list[str] = []
    deletes: list[Optional[list[int]]] = []
    body_segments: list[dict] = []

    for t in tpl:
        name = t["name"]
        lines = t["lines"]
        edit = t["edit"]
        del_ = t["del"]
        for s in range(scale):
            tag = f" {s + 1}" if s > 0 else ""

            p1 += f"{name}{tag}:\n```\n"
            for r in range(1 + s):
                for line in lines:
                    p1 += line + "\n"
            p1 += "```\n\n"

            expected += f"{name}{tag}:\n```\n"
            body_start = len(expected)
            for r in range(1 + s):
                for line in lines:
                    expected += line + "\n"
            body_end = max(body_start, len(expected) - 1)  # strip trailing \n
            expected += "```\n\n"

            body_segments.append({"start": body_start, "end": body_end})
            block_edits.append(edit)
            deletes.append(del_)

    p1 += "## Review Complete\n\nAll code has been reviewed successfully.\n"
    expected += "## Review Complete\n\nAll code has been reviewed successfully.\n"

    # Apply Phase 2 appends to expected
    for i, seg in enumerate(body_segments):
        append_text = block_edits[i]
        insert_pos = seg["end"]
        expected = expected[:insert_pos] + append_text + expected[insert_pos:]
        shift = len(append_text)
        for j in range(i + 1, len(body_segments)):
            body_segments[j]["start"] += shift
            body_segments[j]["end"] += shift
        seg["end"] += shift

    # Apply Phase 3 deletions to expected
    for i, seg in enumerate(body_segments):
        del_ = deletes[i]
        if del_ is None:
            continue
        abs_start = seg["start"] + del_[0]
        abs_end = seg["start"] + del_[1]
        del_len = abs_end - abs_start
        expected = expected[:abs_start] + expected[abs_end:]
        for j in range(i + 1, len(body_segments)):
            body_segments[j]["start"] -= del_len
            body_segments[j]["end"] -= del_len

    return StressContent(phase1=p1, block_edits=block_edits, deletes=deletes, expected=expected)


def build_expected_block_bodies(content: StressContent) -> list[str]:
    """Build per-block expected body strings after Phase 2 + Phase 3."""
    p1 = content.phase1
    bodies: list[str] = []
    lines = p1.split("\n")
    in_block = False
    body = ""
    for line in lines:
        if not in_block and re.match(r"^```", line.strip()):
            in_block = True
            body = ""
            continue
        if in_block and re.match(r"^```", line.strip()):
            in_block = False
            bodies.append(body)
            continue
        if in_block:
            body += ("\n" if body else "") + line

    for i in range(min(len(content.block_edits), len(bodies))):
        bodies[i] += content.block_edits[i]

    for i in range(min(len(content.deletes), len(bodies))):
        del_ = content.deletes[i]
        if del_ is None:
            continue
        s = max(0, min(del_[0], len(bodies[i])))
        e = max(s, min(del_[1], len(bodies[i])))
        bodies[i] = bodies[i][:s] + bodies[i][e:]

    return bodies
