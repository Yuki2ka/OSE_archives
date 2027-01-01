from dataclasses import dataclass, field
from typing import Any, Dict

try:
    from .gap_buffer import GapBuffer
except ImportError:
    from gap_buffer import GapBuffer


class Slot:
    def __init__(self, id: str, spec: dict[str, Any] = None):
        self.id = id
        spec = spec or {}
        self.kind = spec.get("kind", "")
        self.name = spec.get("name", "")
        self.has_name_line = spec.get("hasNameLine", self.name != "")
        self.role = spec.get("role", "code")
        self.open_line = spec.get("openLine", "```")
        self.closed = spec.get("closed", True)
        self.close_line = spec.get("closeLine", "```")
        self.content_is_empty = spec.get("contentIsEmpty", (spec.get("content", "") == ""))
        self.status = "idle"
        self.revision = 0
        self.buf = GapBuffer(spec.get("content", ""))
        self.cache = spec.get("content", "")
        self._dirty = False

    @property
    def text(self) -> str:
        if self._dirty:
            self.cache = str(self.buf)
            self._dirty = False
        return self.cache

    @property
    def char_count(self) -> int:
        if self._dirty:
            return len(self.buf)
        return len(self.cache) if self.cache else len(self.buf)

    def set_text(self, t: str) -> None:
        self.buf.set(t)
        self._dirty = True
        self.content_is_empty = t == ""
        self.revision += 1

    def splice(self, off: int, del_c: int, ins: str) -> None:
        length = len(self.buf)
        off = max(0, min(off, length))
        del_c = max(0, min(del_c, length - off))
        if del_c == 0 and not ins:
            return
        self.buf.splice(off, del_c, ins)
        self._dirty = True
        self.content_is_empty = len(self.buf) == 0
        self.revision += 1

    def append(self, suffix: str) -> None:
        self.splice(len(self.buf), 0, suffix)
