"""Syntax-only discovery of image references in ChatML-compatible text."""

from __future__ import annotations

from dataclasses import dataclass
import re
from typing import Any, Iterable


_IMAGE_EXTENSIONS = {
    "apng", "avif", "bmp", "gif", "heic", "jpeg", "jpg", "png", "svg", "tif", "tiff", "webp",
}
_DATA_RE = re.compile(r"data:image/[A-Za-z0-9.+-]+;base64,[^\s<>()]*", re.IGNORECASE)
_MARKDOWN_RE = re.compile(r"!\[[^\]]*\]\((?P<source>[^)\s]+)(?:\s+[^)]*)?\)")
_WEB_RE = re.compile(r"https?://[^\s<>()]+", re.IGNORECASE)
_FILE_RE = re.compile(r"file://[^\s<>()]+", re.IGNORECASE)


@dataclass(frozen=True)
class ImageReference:
    id: str
    start: int
    end: int
    source: str
    kind: str
    message_id: str | None = None


def find_image_references(text: str, messages: Iterable[dict[str, Any]] = ()) -> list[dict[str, Any]]:
    """Find data URLs, Markdown images, image paths, and web image URLs.

    This function intentionally performs no I/O.  It recognizes an incomplete
    data URL header as a reference so an image editor can appear while a user is
    still typing or streaming a Base64 value.
    """
    spans: list[tuple[int, int, str, str]] = []
    occupied: list[tuple[int, int]] = []

    def add(start: int, end: int, source: str, kind: str) -> None:
        if not source or any(start < used_end and end > used_start for used_start, used_end in occupied):
            return
        spans.append((start, end, source, kind))
        occupied.append((start, end))

    # Markdown has priority so its source range, rather than the surrounding
    # syntax, becomes the editable value in the image card.
    for match in _MARKDOWN_RE.finditer(text):
        source = match.group("source")
        start, end = match.span("source")
        if _looks_like_image_source(source):
            add(start, end, source, _kind_for(source))

    for match in _DATA_RE.finditer(text):
        add(match.start(), match.end(), match.group(0), "data")
    for match in _WEB_RE.finditer(text):
        source = _trim_trailing_punctuation(match.group(0))
        if _looks_like_image_source(source):
            add(match.start(), match.start() + len(source), source, "url")
    for match in _FILE_RE.finditer(text):
        source = _trim_trailing_punctuation(match.group(0))
        if _looks_like_image_source(source):
            add(match.start(), match.start() + len(source), source, "path")

    # A standalone line with an image-like relative or absolute local path is
    # common in LLM responses.  Restricting this to an entire line avoids
    # treating ordinary prose words as paths.
    offset = 0
    for line in text.splitlines(keepends=True):
        without_newline = line.rstrip("\r\n")
        stripped = without_newline.strip()
        if stripped and _looks_like_local_image_path(stripped):
            lead = len(without_newline) - len(without_newline.lstrip())
            start = offset + lead
            add(start, start + len(stripped), stripped, "path")
        offset += len(line)
    if text and not text.endswith(("\n", "\r")) and offset < len(text):
        # splitlines(keepends=True) already includes the final line.  This
        # branch is only defensive for unusual empty/line-ending combinations.
        offset = len(text)

    spans.sort(key=lambda value: (value[0], value[1]))
    previous = list(messages)
    result: list[dict[str, Any]] = []
    for ordinal, (start, end, source, kind) in enumerate(spans):
        message_id = _message_id_for(start, end, previous)
        result.append({
            "id": f"image:{ordinal}",
            "ordinal": ordinal,
            "start": start,
            "end": end,
            "source": source,
            "kind": kind,
            "messageId": message_id,
        })
    return result


def assign_stable_image_ids(
    previous: Iterable[dict[str, Any]],
    current: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    """Reuse live IDs across edits, including path-to-Base64 conversion."""
    old = list(previous)
    used: set[str] = set()
    for index, item in enumerate(current):
        candidate: dict[str, Any] | None = None
        best_distance: int | None = None
        for prior in old:
            prior_id = str(prior.get("id", ""))
            if not prior_id or prior_id in used or prior.get("source") != item["source"]:
                continue
            distance = abs(int(prior.get("start", 0)) - item["start"])
            if best_distance is None or distance < best_distance:
                candidate, best_distance = prior, distance
        if candidate is None and index < len(old):
            prior = old[index]
            if str(prior.get("id", "")) not in used:
                candidate = prior
        if candidate is None:
            for prior in old:
                if str(prior.get("id", "")) not in used:
                    candidate = prior
                    break
        if candidate is not None and candidate.get("id"):
            item["id"] = str(candidate["id"])
        used.add(str(item["id"]))
    return current


def _kind_for(source: str) -> str:
    lower = source.lower()
    if lower.startswith("data:image/"):
        return "data"
    if lower.startswith(("http://", "https://")):
        return "url"
    return "path"


def _message_id_for(start: int, end: int, messages: Iterable[dict[str, Any]]) -> str | None:
    for message in messages:
        if start >= int(message.get("bodyStart", -1)) and end <= int(message.get("bodyEnd", -1)):
            return str(message.get("id"))
    return None


def _trim_trailing_punctuation(source: str) -> str:
    return source.rstrip(".,;:!?")


def _looks_like_image_source(value: str) -> bool:
    lower = value.lower()
    if lower.startswith("data:image/"):
        return True
    if lower.startswith(("http://", "https://", "file://")):
        path = lower.split("?", 1)[0].split("#", 1)[0].rstrip("/")
        return path.rsplit(".", 1)[-1] in _IMAGE_EXTENSIONS if "." in path else False
    return _looks_like_local_image_path(value)


def _looks_like_local_image_path(value: str) -> bool:
    lower = value.lower()
    if lower.startswith(("file://", "data:image/", "http://", "https://")):
        return False
    absolute = value.startswith("/") or bool(re.match(r"^[A-Za-z]:[\\/]", value))
    path_part = lower.split("?", 1)[0].split("#", 1)[0]
    suffix = path_part.rsplit(".", 1)[-1] if "." in path_part else ""
    # Paths are image references only when their extension is known.  An
    # absolute slash-prefixed string (for example /1111) is not enough: it is
    # commonly prose, a command argument, or an incomplete path.
    if suffix not in _IMAGE_EXTENSIONS:
        return False
    return (absolute or "/" in value or "." in value) and not any(character.isspace() for character in value)
