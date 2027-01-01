"""Loss-aware text and image projections for a ChatML block.

A projection changes the *visible active document representation* while the
manager retains the full form elsewhere.  Projections never add private syntax
to the ChatML text.
"""

from __future__ import annotations

import ast
import base64
from dataclasses import dataclass
from enum import Enum
import hashlib
import mimetypes
from pathlib import Path
import re
import struct
from typing import Protocol
from urllib.parse import unquote, urlparse
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from .telemetry import log_event


class ProjectionError(ValueError):
    """A projection cannot be computed for the supplied source."""


class ProjectionMergeConflict(ProjectionError):
    """An edited representation cannot be safely merged into the original."""


class ProjectionType(str, Enum):
    FULL = "full"
    STATS = "stats"
    SIGNATURES = "signatures"
    PREVIEW = "preview"
    BASE64 = "base64"


class Projection(Protocol):
    projection_type: ProjectionType

    def to_represented_text(self, original_text: str) -> str:
        """Create the text placed in the active document."""

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        """Return a full-form text, or reject an unsafe merge."""


class FullProjection:
    projection_type = ProjectionType.FULL

    def to_represented_text(self, original_text: str) -> str:
        return original_text

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        return represented_text


class StatisticsProjection:
    projection_type = ProjectionType.STATS

    def to_represented_text(self, original_text: str) -> str:
        return text_statistics(original_text)

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        expected = self.to_represented_text(original_text)
        if represented_text != expected:
            raise ProjectionMergeConflict(
                "statistics are derived data and cannot be edited; restore the full text first"
            )
        return original_text


def text_statistics(text: str) -> str:
    encoded = text.encode("utf-8")
    lines = 0 if text == "" else text.count("\n") + 1
    digest = hashlib.sha256(encoded).hexdigest()[:16]
    return "\n".join((
        "Statistics",
        f"characters: {len(text)}",
        f"utf8_bytes: {len(encoded)}",
        f"lines: {lines}",
        f"sha256_16: {digest}",
    ))


@dataclass(frozen=True)
class SignatureEntry:
    kind: str
    start: int
    end: int
    display: str


class SignaturesProjection:
    """Python function/class header projection with conservative AST merging.

    The projection deliberately supports valid Python source only.  Each
    rendered entry maps to a source-order definition.  A user may change the
    one-line header (including its name and arguments), but may not add,
    remove, reorder, or change the kind of definitions while folded.  Those
    restrictions make restoring the complete source deterministic.
    """

    projection_type = ProjectionType.SIGNATURES
    _KIND_RE = re.compile(r"^(async\s+def|def|class)\b")

    def to_represented_text(self, original_text: str) -> str:
        entries = self._entries(original_text)
        if not entries:
            return "# No Python functions or classes found."
        return "\n".join(entry.display for entry in entries)

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        entries = self._entries(original_text)
        if not entries:
            if represented_text == self.to_represented_text(original_text):
                return original_text
            raise ProjectionMergeConflict("this block has no Python definitions to merge")

        lines = [line for line in represented_text.splitlines() if line.strip()]
        if len(lines) != len(entries):
            raise ProjectionMergeConflict("folded signatures must keep the same number of definitions")

        replacements: list[tuple[int, int, str]] = []
        for line, entry in zip(lines, entries):
            header = self._header_from_display(line)
            kind = self._kind_of(header)
            if kind != entry.kind:
                raise ProjectionMergeConflict("a folded definition cannot change from one kind to another")
            replacements.append((entry.start, entry.end, header))

        merged = original_text
        for start, end, header in reversed(replacements):
            merged = merged[:start] + header + merged[end:]
        try:
            ast.parse(merged)
        except SyntaxError as exc:
            raise ProjectionMergeConflict(f"edited signature is not valid Python: {exc.msg}") from exc
        return merged

    def _entries(self, source: str) -> list[SignatureEntry]:
        try:
            tree = ast.parse(source)
        except SyntaxError as exc:
            raise ProjectionError(f"signature folding requires valid Python: {exc.msg}") from exc

        offsets = _line_offsets(source)
        entries: list[SignatureEntry] = []
        nodes = [
            node for node in ast.walk(tree)
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
        ]
        nodes.sort(key=lambda node: (node.lineno, node.col_offset))
        for node in nodes:
            line_start = offsets[node.lineno - 1]
            line_end = source.find("\n", line_start)
            if line_end == -1:
                line_end = len(source)
            line = source[line_start:line_end]
            indentation = line[:len(line) - len(line.lstrip(" \t"))]
            start = line_start + len(indentation)
            end = _header_end(source, start)
            header = _normalise_header(source[start:end])
            kind = self._kind_of(header)
            if kind is None:
                raise ProjectionError("could not locate a Python definition header")
            entries.append(SignatureEntry(
                kind=kind,
                start=start,
                end=end,
                display=f"{indentation}{header} ...",
            ))
        return entries

    def _header_from_display(self, line: str) -> str:
        stripped = line.strip()
        if not stripped.endswith("..."):
            raise ProjectionMergeConflict("each folded line must end with an ellipsis")
        header = _normalise_header(stripped[:-3].rstrip())
        if not header.endswith(":") or self._kind_of(header) is None:
            raise ProjectionMergeConflict("each folded line must be a def, async def, or class header")
        return header

    def _kind_of(self, header: str) -> str | None:
        match = self._KIND_RE.match(header)
        return match.group(1) if match else None


def _line_offsets(source: str) -> list[int]:
    offsets = [0]
    for index, character in enumerate(source):
        if character == "\n":
            offsets.append(index + 1)
    return offsets


def _normalise_header(header: str) -> str:
    return re.sub(r"\s+", " ", header).strip()


def _header_end(source: str, start: int) -> int:
    """Find the definition colon while respecting strings and brackets."""
    parens = brackets = braces = 0
    quote: str | None = None
    escaped = False
    index = start
    while index < len(source):
        character = source[index]
        if quote is not None:
            if escaped:
                escaped = False
            elif character == "\\":
                escaped = True
            elif source.startswith(quote, index):
                index += len(quote)
                quote = None
                continue
            index += 1
            continue
        if source.startswith("'''", index) or source.startswith('\"\"\"', index):
            quote = source[index:index + 3]
            index += 3
            continue
        if character in ("'", '\"'):
            quote = character
        elif character == "(":
            parens += 1
        elif character == ")":
            parens -= 1
        elif character == "[":
            brackets += 1
        elif character == "]":
            brackets -= 1
        elif character == "{":
            braces += 1
        elif character == "}":
            braces -= 1
        elif character == ":" and parens == 0 and brackets == 0 and braces == 0:
            return index + 1
        index += 1
    raise ProjectionError("unterminated Python definition header")


@dataclass(frozen=True)
class ImageInfo:
    mime_type: str
    size_bytes: int
    width: int | None
    height: int | None
    sha256_16: str


class ImageCodec:
    """Resolves local image references and validates data URLs.

    Existing absolute local files may be read outside the working root; relative
    paths remain rooted in the working folder.  HTTP(S) image references can be
    fetched on demand for preview or Base64 conversion, with a short timeout,
    MIME validation, bounded response size, and a per-session memory cache.
    """

    def __init__(
        self,
        working_root: str | Path,
        *,
        max_bytes: int = 20 * 1024 * 1024,
        allow_network: bool = True,
        network_timeout: float = 10.0,
    ):
        self.working_root = Path(working_root).expanduser().resolve()
        self.max_bytes = max_bytes
        self.allow_network = allow_network
        self.network_timeout = network_timeout
        self._remote_cache: dict[str, tuple[str, bytes]] = {}

    def clear_remote_cache(self) -> None:
        self._remote_cache.clear()

    def has_remote_cache(self, url: str) -> bool:
        return url in self._remote_cache

    def to_data_url(self, source: str) -> str:
        mime_type, payload = self.read(source)
        encoded = base64.b64encode(payload).decode("ascii")
        return f"data:{mime_type};base64,{encoded}"

    def read(self, source: str) -> tuple[str, bytes]:
        value = source.strip()
        if value.startswith("data:"):
            return self.decode_data_url(value)
        parsed = urlparse(value)
        if parsed.scheme.lower() in ("http", "https"):
            return self.fetch_remote(value)
        path = self.resolve_local_reference(value)
        try:
            payload = path.read_bytes()
        except OSError as exc:
            raise ProjectionError(f"cannot read image reference: {path}") from exc
        self._check_size(payload)
        mime_type = mimetypes.guess_type(path.name)[0] or _sniff_mime(payload) or "application/octet-stream"
        return mime_type, payload

    def fetch_remote(self, url: str, *, retries: int = 2) -> tuple[str, bytes]:
        """Fetch and cache a remote image without allowing an unbounded read.

        Standard redirects are followed by ``urlopen``. A browser-like Accept
        header improves compatibility with CDNs that otherwise return an HTML
        landing page, and a small retry budget handles transient DNS/TLS errors.
        """
        if not self.allow_network:
            raise ProjectionError("network image fetching is disabled")
        cached = self._remote_cache.get(url)
        if cached is not None:
            log_event("image_remote_cache_hit", url=url, bytes=len(cached[1]))
            return cached
        request = Request(url, headers={
            "User-Agent": "SingleText/1.0 image-preview",
            "Accept": "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        })
        last_error: BaseException | None = None
        for attempt in range(retries + 1):
            try:
                log_event("image_remote_fetch_started", url=url, attempt=attempt + 1)
                with urlopen(request, timeout=self.network_timeout) as response:
                    header_length = response.headers.get("Content-Length")
                    try:
                        declared_length = int(header_length) if header_length else None
                    except ValueError:
                        declared_length = None
                    if declared_length is not None and declared_length > self.max_bytes:
                        raise ProjectionError(f"remote image exceeds configured size limit of {self.max_bytes} bytes")
                    payload = response.read(self.max_bytes + 1)
                    header_mime = response.headers.get_content_type()
                    final_url = response.geturl()
                self._check_size(payload)
                sniffed = _sniff_mime(payload)
                mime_type = header_mime if header_mime and header_mime.startswith("image/") else (sniffed or "application/octet-stream")
                if not mime_type.startswith("image/") and not sniffed:
                    raise ProjectionError("remote response is not a recognized image")
                value = (mime_type, payload)
                self._remote_cache[url] = value
                self._remote_cache[final_url] = value
                log_event("image_remote_fetch_succeeded", url=url, final_url=final_url, mime_type=mime_type, bytes=len(payload))
                return value
            except ProjectionError:
                raise
            except (HTTPError, URLError, OSError, ValueError) as exc:
                last_error = exc
                if attempt < retries:
                    continue
        log_event("image_remote_fetch_failed", url=url, error=type(last_error).__name__ if last_error else "unknown")
        raise ProjectionError(f"cannot fetch remote image: {url}") from last_error

    def decode_data_url(self, value: str) -> tuple[str, bytes]:
        match = re.fullmatch(r"data:([^;,]+);base64,([A-Za-z0-9+/=\s]*)", value, flags=re.DOTALL)
        if not match:
            raise ProjectionError("image data must be a base64 data URL")
        mime_type = match.group(1).lower()
        if not mime_type.startswith("image/") and mime_type != "application/octet-stream":
            raise ProjectionError("data URL is not an image or opaque binary payload")
        try:
            payload = base64.b64decode(re.sub(r"\s+", "", match.group(2)), validate=True)
        except (ValueError, UnicodeEncodeError) as exc:
            raise ProjectionError("invalid base64 image data") from exc
        self._check_size(payload)
        return mime_type, payload

    def resolve_local_reference(self, reference: str) -> Path:
        if not reference:
            raise ProjectionError("empty image reference")
        # ``urlparse`` treats a Windows drive letter such as Z:\\image.webp as
        # a URI scheme ("z"), so recognize drive paths before URL parsing.
        windows_drive_path = bool(re.match(r"^[A-Za-z]:[\\\\/]", reference))
        parsed = urlparse(reference) if not windows_drive_path else None
        if parsed is not None and parsed.scheme and parsed.scheme != "file":
            raise ProjectionError("reference is not a local image path")
        if parsed is not None and parsed.scheme == "file":
            if parsed.netloc not in ("", "localhost"):
                raise ProjectionError("remote file URLs are not supported")
            raw_path = Path(unquote(parsed.path))
        else:
            raw_path = Path(reference)
        candidate = raw_path if raw_path.is_absolute() else self.working_root / raw_path
        candidate = candidate.resolve(strict=False)
        try:
            candidate.relative_to(self.working_root)
        except ValueError:
            # An absolute local path which already exists is a direct user
            # reference and is safe to read.  Relative paths may never escape
            # the configured root, and absent external paths are rejected.
            if not raw_path.is_absolute() or not candidate.exists():
                raise ProjectionError(
                    "outside-root image paths must be existing absolute local files"
                )
        return candidate

    def inspect(self, source: str) -> ImageInfo:
        mime_type, payload = self.read(source)
        width, height = _image_dimensions(payload)
        return ImageInfo(
            mime_type=mime_type,
            size_bytes=len(payload),
            width=width,
            height=height,
            sha256_16=hashlib.sha256(payload).hexdigest()[:16],
        )

    def _check_size(self, payload: bytes) -> None:
        if len(payload) > self.max_bytes:
            raise ProjectionError(f"image exceeds configured size limit of {self.max_bytes} bytes")


class Base64Projection:
    projection_type = ProjectionType.BASE64

    def __init__(self, codec: ImageCodec):
        self.codec = codec

    def to_represented_text(self, original_text: str) -> str:
        return self.codec.to_data_url(original_text)

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        mime_type, edited = self.codec.decode_data_url(represented_text.strip())
        _, original = self.codec.read(original_text)
        if edited == original:
            return original_text
        encoded = base64.b64encode(edited).decode("ascii")
        return f"data:{mime_type};base64,{encoded}"


class PreviewProjection:
    """A non-destructive projection; UI code renders ``preview`` separately."""

    projection_type = ProjectionType.PREVIEW

    def __init__(self, codec: ImageCodec):
        self.codec = codec

    def to_represented_text(self, original_text: str) -> str:
        self.codec.inspect(original_text)
        return original_text

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        if represented_text != original_text:
            raise ProjectionMergeConflict("preview mode does not expose editable text")
        return original_text

    def preview(self, original_text: str) -> ImageInfo:
        return self.codec.inspect(original_text)


class ImageStatisticsProjection:
    projection_type = ProjectionType.STATS

    def __init__(self, codec: ImageCodec):
        self.codec = codec

    def to_represented_text(self, original_text: str) -> str:
        info = self.codec.inspect(original_text)
        dimensions = "unknown" if info.width is None or info.height is None else f"{info.width}x{info.height}"
        return "\n".join((
            "Image statistics",
            f"mime_type: {info.mime_type}",
            f"bytes: {info.size_bytes}",
            f"dimensions: {dimensions}",
            f"sha256_16: {info.sha256_16}",
        ))

    def merge_edits(self, represented_text: str, original_text: str) -> str:
        if represented_text != self.to_represented_text(original_text):
            raise ProjectionMergeConflict(
                "image statistics are derived data and cannot be edited; restore first"
            )
        return original_text


def _sniff_mime(payload: bytes) -> str | None:
    if payload.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if payload.startswith((b"GIF87a", b"GIF89a")):
        return "image/gif"
    if payload.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if payload.startswith(b"RIFF") and payload[8:12] == b"WEBP":
        return "image/webp"
    return None


def _image_dimensions(payload: bytes) -> tuple[int | None, int | None]:
    if payload.startswith(b"\x89PNG\r\n\x1a\n") and len(payload) >= 24:
        return struct.unpack(">II", payload[16:24])
    if payload.startswith((b"GIF87a", b"GIF89a")) and len(payload) >= 10:
        return struct.unpack("<HH", payload[6:10])
    if payload.startswith(b"\xff\xd8"):
        return _jpeg_dimensions(payload)
    if payload.startswith(b"RIFF") and payload[8:12] == b"WEBP":
        return _webp_dimensions(payload)
    return None, None


def _jpeg_dimensions(payload: bytes) -> tuple[int | None, int | None]:
    index = 2
    while index + 9 < len(payload):
        if payload[index] != 0xFF:
            index += 1
            continue
        while index < len(payload) and payload[index] == 0xFF:
            index += 1
        if index >= len(payload):
            break
        marker = payload[index]
        index += 1
        if marker in (0xD8, 0xD9) or 0xD0 <= marker <= 0xD7:
            continue
        if index + 2 > len(payload):
            break
        length = int.from_bytes(payload[index:index + 2], "big")
        if length < 2 or index + length > len(payload):
            break
        if marker in (0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE, 0xCF) and length >= 7:
            height = int.from_bytes(payload[index + 3:index + 5], "big")
            width = int.from_bytes(payload[index + 5:index + 7], "big")
            return width, height
        index += length
    return None, None


def _webp_dimensions(payload: bytes) -> tuple[int | None, int | None]:
    if len(payload) < 30:
        return None, None
    chunk = payload[12:16]
    if chunk == b"VP8X" and len(payload) >= 30:
        width = int.from_bytes(payload[24:27], "little") + 1
        height = int.from_bytes(payload[27:30], "little") + 1
        return width, height
    if chunk == b"VP8 " and len(payload) >= 30 and payload[23:26] == b"\x9d\x01\x2a":
        width = int.from_bytes(payload[26:28], "little") & 0x3FFF
        height = int.from_bytes(payload[28:30], "little") & 0x3FFF
        return width, height
    if chunk == b"VP8L" and len(payload) >= 25 and payload[20] == 0x2F:
        bits = int.from_bytes(payload[21:25], "little")
        return (bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1
    return None, None
