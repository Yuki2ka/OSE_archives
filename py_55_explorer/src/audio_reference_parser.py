"""Syntax-only discovery of explicit audio references."""
from __future__ import annotations

import re
from typing import Any, Iterable

AUDIO_EXTENSIONS = {"aac", "aiff", "flac", "m4a", "mka", "mp3", "oga", "ogg", "opus", "wav", "weba", "wma"}
_MARKDOWN_RE = re.compile(r"!?\[[^\]]*\]\((?P<source>[^)\s]+)(?:\s+[^)]*)?\)")
_URL_RE = re.compile(r"(?:https?://|file://)[^\s<>()]+", re.IGNORECASE)


def _trim(source: str) -> str:
    return source.rstrip(".,;:!?")


def is_audio_reference(source: str) -> bool:
    """Return true only for a path/URL with a known audio extension."""
    value = _trim(source)
    path = value.split("?", 1)[0].split("#", 1)[0].rstrip("/")
    return "." in path and path.rsplit(".", 1)[-1].lower() in AUDIO_EXTENSIONS


def find_audio_references(text: str, messages: Iterable[dict[str, Any]] = ()) -> list[dict[str, Any]]:
    spans: list[tuple[int, int, str]] = []
    used: list[tuple[int, int]] = []

    def add(start: int, end: int, source: str) -> None:
        if not is_audio_reference(source) or any(start < b and end > a for a, b in used):
            return
        spans.append((start, end, source)); used.append((start, end))

    for match in _MARKDOWN_RE.finditer(text):
        source = _trim(match.group("source")); start = match.start("source")
        add(start, start + len(source), source)
    for match in _URL_RE.finditer(text):
        source = _trim(match.group(0)); add(match.start(), match.start() + len(source), source)

    offset = 0
    for line in text.splitlines(keepends=True):
        raw = line.rstrip("\r\n"); source = raw.strip()
        if source and is_audio_reference(source):
            start = offset + len(raw) - len(raw.lstrip())
            add(start, start + len(source), source)
        offset += len(line)

    messages = list(messages)
    spans.sort()
    result = []
    for ordinal, (start, end, source) in enumerate(spans):
        message_id = next((str(m.get("id")) for m in messages
                           if start >= int(m.get("bodyStart", -1)) and end <= int(m.get("bodyEnd", -1))), None)
        result.append({"id": f"audio:{ordinal}", "ordinal": ordinal, "start": start, "end": end,
                       "source": source, "messageId": message_id})
    return result


def assign_stable_audio_ids(previous: Iterable[dict[str, Any]], current: list[dict[str, Any]]) -> list[dict[str, Any]]:
    old = list(previous); used: set[str] = set()
    for index, item in enumerate(current):
        candidate = next((p for p in old if p.get("source") == item["source"] and str(p.get("id")) not in used), None)
        if candidate is None and index < len(old) and str(old[index].get("id")) not in used:
            candidate = old[index]
        if candidate is not None:
            item["id"] = str(candidate["id"])
        used.add(str(item["id"]))
    return current
