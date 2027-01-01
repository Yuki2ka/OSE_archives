"""Stateless helpers used by the GUI layer."""

from __future__ import annotations

import hashlib
from typing import Any, Dict, List, Optional

from src.chatml_parser import START, END


def im_start(role: str) -> str:
    return f"{START}{role}"


SAMPLE = f"""{im_start('system')}
You are a concise assistant.

Policy
```text
Answer directly and safely.
```
{END}
{im_start('user')}
Explain how this editor works.

Example
```js
console.log("One source; two editable projections.");
```
{END}
"""


def fallback_diff(old: str, new: str) -> Dict[str, Any]:
    s = 0
    m = min(len(old), len(new))
    while s < m and old[s] == new[s]:
        s += 1
    oe, ne = len(old), len(new)
    while oe > s and ne > s and old[oe - 1] == new[ne - 1]:
        oe -= 1
        ne -= 1
    return {"start": s, "end": oe, "inserted": new[s:ne]}


def derive_delta(before: Optional[Dict[str, Any]], known: str, current: str) -> Dict[str, Any]:
    if not before:
        return fallback_diff(known, current)
    return fallback_diff(before["value"], current)


def percentile(values: List[float], p: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, int(len(ordered) * p))
    return ordered[idx]


def build_bench_message(index: int, lines: int = 2) -> str:
    body = "\n".join([f"line {index}:{n} — parser payload" for n in range(lines)])
    role = "user" if index % 2 else "system"
    return f"{im_start(role)}\nmessage {index}\n```js\n{body}\n```\n{END}\n"


def build_bench_document(count: int, lines: int = 2) -> str:
    return "".join([build_bench_message(i, lines) for i in range(count)])


def block_fence_label(block: Dict[str, Any]) -> str:
    title = str(block.get("title", "")).strip()
    return f"```{title}" if title and title != "plain text" else "```"


def block_card_label(block: Dict[str, Any]) -> str:
    name = block.get("name") if not block.get("unnamed") else None
    if not name:
        name = block.get("name") or "Unnamed block"
    return f"{name}  {block_fence_label(block)}"


def auto_size_text_area(area: Any, min_lines: int = 2, max_lines: int = 200) -> None:
    try:
        if not hasattr(area, "winfo_exists") or not area.winfo_exists():
            return
        text = area.get("1.0", "end-1c")
        # Strip trailing whitespace/newlines so a single line isn't counted as 2
        text = text.rstrip("\n\r")
        lines = len(text.splitlines()) if text else 1
        try:
            dl = area.count("1.0", "end-1c", "displaylines")
            if dl and len(dl) > 0 and dl[0] is not None:
                display = max(1, int(dl[0]))
                lines = max(lines, display)
        except Exception:
            pass
        target_height = max(min_lines, min(max_lines, lines))
        try:
            current = int(area.cget("height"))
            if current != target_height:
                area.configure(height=target_height)
                area.update_idletasks()
        except Exception:
            pass
    except Exception:
        pass
