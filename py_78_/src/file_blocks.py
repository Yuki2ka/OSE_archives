"""Build, locate and remove per-file markdown chunks inside a ChatML message.

A "file chunk" is the explorer's document representation of one attached file:

    <path line, relative to the working root>
    <opening fence with language>
    <file content or extracted signatures>
    <closing fence>

The path line doubles as the parser's block ``name``, so a chunk is always
rediscoverable after any reparse by ``block.name == display_path`` — no hidden
markers, no UI-only syntax.
"""

from __future__ import annotations

import hashlib
import os
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Dict, Optional

from .text_utils import normalize_line_endings

# Fence info-string per extension (kept intentionally small; unknown → bare fence).
EXT_LANG = {
    "py": "py", "pyw": "py",
    "js": "js", "mjs": "js", "cjs": "js", "jsx": "jsx",
    "ts": "ts", "tsx": "tsx",
    "json": "json", "yaml": "yaml", "yml": "yaml", "toml": "toml",
    "html": "html", "htm": "html", "css": "css", "scss": "scss",
    "md": "md", "markdown": "md", "rst": "rst",
    "sh": "sh", "bash": "sh", "zsh": "sh", "ps1": "powershell", "bat": "bat",
    "c": "c", "h": "c", "cpp": "cpp", "hpp": "cpp", "cc": "cpp",
    "cs": "csharp", "java": "java", "kt": "kotlin", "go": "go", "rs": "rust",
    "rb": "ruby", "php": "php", "swift": "swift", "lua": "lua", "r": "r",
    "sql": "sql", "xml": "xml", "ini": "ini", "cfg": "ini", "conf": "ini",
    "dockerfile": "dockerfile", "makefile": "makefile",
    "wgsl": "wgsl", "glsl": "glsl", "vert": "glsl", "frag": "glsl",
    "txt": "", "text": "", "log": "", "csv": "csv", "tsv": "",
}


def file_ext(path: str | Path) -> str:
    name = Path(path).name.lower()
    if "." not in name:
        return name  # Makefile / Dockerfile style
    return name.rsplit(".", 1)[-1]


def lang_for_ext(ext: str) -> str:
    return EXT_LANG.get((ext or "").lower(), "")


def digest(text: str) -> str:
    return hashlib.blake2b(text.encode("utf-8")).hexdigest()


def is_binary_file(path: str | Path, probe_bytes: int = 8192) -> bool:
    try:
        with open(path, "rb") as stream:
            probe = stream.read(probe_bytes)
    except OSError:
        return True
    return b"\x00" in probe


def read_file_normalized(path: str | Path) -> Optional[str]:
    """Read a text file with LF-normalized line endings; None when unreadable."""
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as stream:
            content = stream.read()
    except OSError:
        return None
    return normalize_line_endings(content)


def display_path_for(path: str | Path, working_root: str | Path) -> str:
    """Path line used as the chunk name: root-relative when possible."""
    resolved = Path(path).expanduser().resolve(strict=False)
    working = Path(working_root).expanduser().resolve()
    try:
        return resolved.relative_to(working).as_posix()
    except ValueError:
        if str(path).startswith("/"):
            return str(path)
        return resolved.as_posix()


def fence_for(body: str) -> str:
    """A fence long enough that the body can never terminate it early."""
    longest = 0
    run = 0
    for char in body:
        run = run + 1 if char == "`" else 0
        longest = max(longest, run)
    return "`" * max(3, longest + 1)


def build_chunk(display_path: str, body: str, lang: str = "") -> str:
    """The canonical chunk text (no leading/trailing separators)."""
    fence = fence_for(body)
    return f"{display_path}\n{fence}{lang}\n{body}\n{fence}"


@dataclass(frozen=True)
class ChunkSpan:
    """The exact deletable range of a chunk inside the source document."""
    start: int
    end: int


def chunk_span(text: str, block: Dict[str, Any]) -> ChunkSpan:
    """Span of a chunk: path line + fences (no separator handling).

    ``block`` is a parser card (openStart / closeEnd / bodyEnd / unnamed).
    Whether a blank separator line precedes the chunk is decided by the
    caller (the engine records whether the insert added one), because a
    pre-existing blank line and an inserted separator are locally
    indistinguishable.
    """
    open_start = int(block["openStart"])
    start = open_start
    if not block.get("unnamed", True) and open_start > 0:
        # The path line sits directly above the opening fence.
        start = text.rfind("\n", 0, open_start - 1) + 1
    if block.get("closed", False):
        end = int(block["closeEnd"])
    else:
        end = int(block["bodyEnd"])
    return ChunkSpan(start, end)


def insertion_for(text: str, position: int, chunk: str) -> tuple[int, str, bool]:
    """Return (position, inserted_text, padded) for a clean chunk insert.

    ``position`` is snapped back to a line start.  A blank separator line is
    prefixed when the chunk would otherwise touch a non-empty previous line;
    ``padded`` reports that so the matching delete can remove exactly what
    was added (byte-exact insert/delete pairing).
    """
    position = max(0, min(position, len(text)))
    # Snap to the start of the current line.
    line_start = text.rfind("\n", 0, position) + 1
    position = line_start
    padded = position >= 2 and text[position - 1] == "\n" and text[position - 2] != "\n"
    prefix = "\n" if padded else ""
    inserted = f"{prefix}{chunk}\n"
    return position, inserted, padded


def snap_outside_blocks(position: int, message: Dict[str, Any], blocks: list[Dict[str, Any]], text: str) -> int:
    """Clamp a position into the message body and move it out of any block."""
    body_start = int(message["bodyStart"])
    body_end = int(message["bodyEnd"])
    position = max(body_start, min(position, body_end))
    for block in blocks:
        if block.get("messageId") != message.get("id"):
            continue
        span = chunk_span(text, block)
        if span.start < position < span.end:
            return span.end
    return position
