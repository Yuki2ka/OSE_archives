"""Text normalization helpers shared by the explorer engine.

Ported from dev_helper/common/text_utils.py (2way explorer project) and
trimmed to what py_m2w needs: LF normalization and optional tab indentation.
"""

from __future__ import annotations

import math
import re

PRESERVE_SPACE_EXTS = {
    "py", "txt", "json", "md", "yaml", "yml", "toml",
    "xml", "sh", "bash", "makefile", "dockerfile", "csv", "tsv",
}


def normalize_line_endings(text: str) -> str:
    """Convert CRLF and CR line endings to Unix LF."""
    return text.replace("\r\n", "\n").replace("\r", "\n")


def trim_trailing_whitespace(text: str) -> str:
    """Remove trailing spaces and tabs from each line."""
    return "\n".join(line.rstrip() for line in text.split("\n"))


def normalize_indentation_to_tabs(
    text: str,
    ext: str,
    preserve_space_exts: set[str] | None = None,
) -> str:
    """Convert leading space indentation to tabs (heuristic unit detection)."""
    if preserve_space_exts is None:
        preserve_space_exts = PRESERVE_SPACE_EXTS

    if ext in preserve_space_exts:
        return text

    lines = text.split("\n")
    space_counts: list[int] = []
    tab_counts: list[int] = []

    for line in lines:
        if not line:
            continue
        if line.startswith("\t"):
            tab_counts.append(len(line) - len(line.lstrip("\t")))
        elif line.startswith(" "):
            match = re.match(r"^( +)\S", line)
            if match:
                space_counts.append(len(match.group(1)))

    if not space_counts:
        return text

    if tab_counts and space_counts:
        avg_s = sum(space_counts) / len(space_counts)
        avg_t = sum(tab_counts) / len(tab_counts)
        space_unit = avg_s / avg_t if avg_t != 0 else 4
    else:
        detected_gcd = space_counts[0]
        for count in space_counts[1:]:
            detected_gcd = math.gcd(detected_gcd, count)
        space_unit = (
            detected_gcd
            if detected_gcd in (2, 4, 8)
            else (space_counts[0] if len(space_counts) == 1 else 4)
        )

    processed_lines: list[str] = []
    for line in lines:
        if not line or line.startswith("\t"):
            processed_lines.append(line)
            continue
        match = re.match(r"^( +)(.*)$", line)
        if match:
            spaces, content = match.groups()
            tab_depth = max(1, round(len(spaces) / space_unit))
            processed_lines.append("\t" * tab_depth + content)
        else:
            processed_lines.append(line)

    return "\n".join(processed_lines)
