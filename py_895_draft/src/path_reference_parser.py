"""Syntax-only discovery of generic file/path references inside messages.

Image and audio references have specialised cards, but v60 also needs the
block panel/explorer to see ordinary file mentions such as ``src/app.py`` or
``docs/spec.md`` even when they are not expanded into fenced code blocks yet.
This module performs no disk I/O; it only records source spans.
"""

from __future__ import annotations

import re
from typing import Any, Iterable

from .audio_reference_parser import is_audio_reference

_FILE_EXTENSIONS = {
    "asm", "bat", "c", "cc", "cfg", "conf", "cpp", "cs", "css", "csv",
    "dockerfile", "go", "h", "hpp", "htm", "html", "ini", "java", "jl",
    "js", "jsx", "json", "kt", "lock", "log", "lua", "m", "md", "mjs",
    "php", "pl", "ps1", "py", "pyw", "r", "rb", "rs", "rst", "scss",
    "sh", "sql", "svg", "swift", "toml", "ts", "tsx", "txt", "xml", "yaml", "yml",
}
_IMAGE_EXTENSIONS = {"apng", "avif", "bmp", "gif", "heic", "jpeg", "jpg", "png", "svg", "tif", "tiff", "webp"}
_MEDIA_EXTENSIONS = _IMAGE_EXTENSIONS | {"aac", "aiff", "flac", "m4a", "mka", "mp3", "oga", "ogg", "opus", "wav", "weba", "wma"}

_MARKDOWN_LINK_RE = re.compile(r"(?<!!)\[[^\]]*\]\((?P<source>[^)\s]+)(?:\s+[^)]*)?\)")
_URL_RE = re.compile(r"(?:https?://|file://)[^\s<>()]+", re.IGNORECASE)
_WINDOWS_ABS_RE = re.compile(r"^[A-Za-z]:[\\/]")


def find_file_references(text: str, messages: Iterable[dict[str, Any]] = ()) -> list[dict[str, Any]]:
    spans: list[tuple[int, int, str, str]] = []
    occupied: list[tuple[int, int]] = []

    def add(start: int, end: int, source: str, kind: str) -> None:
        source = _trim(source)
        if not source or not _looks_like_file_reference(source):
            return
        if _is_media_reference(source):
            # Media cards are handled by image/audio parsers; avoid duplicate
            # generic file cards for the same path.
            return
        if any(start < used_end and end > used_start for used_start, used_end in occupied):
            return
        spans.append((start, end, source, kind))
        occupied.append((start, end))

    for match in _MARKDOWN_LINK_RE.finditer(text):
        source = _trim(match.group("source"))
        add(match.start("source"), match.start("source") + len(source), source, _kind_for(source))

    for match in _URL_RE.finditer(text):
        source = _trim(match.group(0))
        add(match.start(), match.start() + len(source), source, _kind_for(source))

    # Standalone line references are common in LLM chat/context dumps:
    #     src/main.py
    #     ```python
    #     ...
    # Restrict to whole lines to avoid treating prose words as paths.
    offset = 0
    in_fence = False
    fence_mark = ""
    fence_len = 0
    lines = text.splitlines(keepends=True)
    for line_index, line in enumerate(lines):
        raw = line.rstrip("\r\n")
        stripped = raw.strip()
        fence = _fence_marker(stripped)
        if fence and not in_fence:
            in_fence = True
            fence_mark, fence_len = fence
            offset += len(line)
            continue
        if fence and in_fence and fence[0] == fence_mark and fence[1] >= fence_len:
            in_fence = False
            fence_mark, fence_len = "", 0
            offset += len(line)
            continue
        next_stripped = lines[line_index + 1].strip() if line_index + 1 < len(lines) else ""
        names_a_fenced_block = bool(_fence_marker(next_stripped))
        if not in_fence and not names_a_fenced_block and stripped and _looks_like_file_reference(stripped):
            lead = len(raw) - len(raw.lstrip())
            start = offset + lead
            add(start, start + len(stripped), stripped, _kind_for(stripped))
        offset += len(line)

    message_records = list(messages)
    spans.sort(key=lambda value: (value[0], value[1]))
    result: list[dict[str, Any]] = []
    for ordinal, (start, end, source, kind) in enumerate(spans):
        message_id = _message_id_for(start, end, message_records)
        result.append({
            "id": f"file:{ordinal}",
            "ordinal": ordinal,
            "start": start,
            "end": end,
            "source": source,
            "kind": kind,
            "messageId": message_id,
        })
    return result


def assign_stable_file_ids(previous: Iterable[dict[str, Any]], current: list[dict[str, Any]]) -> list[dict[str, Any]]:
    old = list(previous)
    used: set[str] = set()
    for index, item in enumerate(current):
        candidate = next(
            (p for p in old if p.get("source") == item.get("source") and str(p.get("id", "")) not in used),
            None,
        )
        if candidate is None and index < len(old) and str(old[index].get("id", "")) not in used:
            candidate = old[index]
        if candidate is not None and candidate.get("id"):
            item["id"] = str(candidate["id"])
        used.add(str(item.get("id", "")))
    return current


def _trim(source: str) -> str:
    return source.strip().rstrip(".,;:!?")


def _kind_for(source: str) -> str:
    lower = source.lower()
    if lower.startswith(("http://", "https://")):
        return "url"
    if lower.startswith("file://"):
        return "file-url"
    return "path"


def _extension(source: str) -> str:
    value = source.split("?", 1)[0].split("#", 1)[0].rstrip("/\\")
    name = value.rsplit("/", 1)[-1].rsplit("\\", 1)[-1].lower()
    if "." not in name:
        return name if name in {"makefile", "dockerfile"} else ""
    return name.rsplit(".", 1)[-1]


def _looks_like_file_reference(source: str) -> bool:
    if any(ch.isspace() for ch in source):
        return False
    lower = source.lower()
    if lower.startswith(("http://", "https://", "file://")):
        return bool(_extension(source))
    ext = _extension(source)
    if ext not in _FILE_EXTENSIONS and ext not in _MEDIA_EXTENSIONS:
        return False
    return source.startswith("/") or bool(_WINDOWS_ABS_RE.match(source)) or "/" in source or "\\" in source or "." in source


def _is_media_reference(source: str) -> bool:
    if is_audio_reference(source):
        return True
    ext = _extension(source).lower()
    return ext in _IMAGE_EXTENSIONS


def _message_id_for(start: int, end: int, messages: Iterable[dict[str, Any]]) -> str | None:
    for message in messages:
        if start >= int(message.get("bodyStart", -1)) and end <= int(message.get("bodyEnd", -1)):
            return str(message.get("id"))
    return None


def _fence_marker(stripped: str) -> tuple[str, int] | None:
    if stripped.startswith("```"):
        return "`", len(stripped) - len(stripped.lstrip("`"))
    if stripped.startswith("~~~"):
        return "~", len(stripped) - len(stripped.lstrip("~"))
    return None
