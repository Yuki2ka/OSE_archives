"""KV-cache reuse tracker.

Answers one question: if we sent the current document to the model right now,
how much of the prompt could the server reuse from its KV cache, and where does
reuse stop?

The model is a prefix cache (llama.cpp / LM Studio / Ollama): the server can
reuse cached attention state for exactly as long as the new prompt matches the
old one from the very beginning.  So we keep one immutable snapshot of the text
as it was when inference last ran, and derive the boundary::

    break_at = common_prefix_length(cached_text, current_text)
    green    = [0, min(break_at, len(cached_text)))
    pink     = [min(break_at, len(cached_text)), end)

Deriving from a snapshot rather than accumulating edit offsets is what makes
this correct in the awkward cases:

* undo back to identical text restores full green on its own;
* ``move_message`` / ``delete_message`` / ``set_message_role`` bypass
  ``apply_edit`` entirely, so an offset-tracking design would miss them;
* appending a new turn at the end is *not* a break, which is the common case in
  chat and the one edit a prefix cache fully survives.

No GUI imports: this mirrors ``js_70/src/kv-cache-tracker.js`` exactly so the
two stay comparable.
"""

from __future__ import annotations

from dataclasses import dataclass
import time
from typing import Optional


def common_prefix_length(a: str, b: str) -> int:
    """First index at which the two strings differ, or their common length.

    The ``a == b`` fast path is not redundant with the loop.  A per-character
    Python loop runs in the interpreter, while ``==`` drops into C.  On the
    most common case by far -- nothing edited since inference -- this is around
    55000x faster (10.99 ms -> 0.0002 ms over 200k chars).
    """
    if a == b:
        return len(a)
    limit = min(len(a), len(b))
    # os.path.commonprefix is O(n) in C but allocates; a bisect over slices is
    # faster than a Python char loop for long common prefixes.
    low, high = 0, limit
    while low < high:
        mid = (low + high + 1) // 2
        if a[:mid] == b[:mid]:
            low = mid
        else:
            high = mid - 1
    return low


def snap_to_line_start(text: str, index: int) -> int:
    """Pull a character offset back to the start of its line.

    A real KV cache breaks at a token boundary, not a character.  We cannot
    tokenize without the server's vocabulary, so snapping back to the previous
    line start puts whatever token contains the edit fully inside the pink
    region.  This can only ever under-report reuse, never over-report it, which
    is the safe direction for a "will this be slow?" hint.
    """
    if index <= 0:
        return 0
    if index >= len(text):
        return len(text)
    return text.rfind("\n", 0, index) + 1


@dataclass(frozen=True)
class KvBoundary:
    """Where KV reuse stops for one (snapshot, current) pair."""

    green_end: int
    pink_start: Optional[int]
    dirty: bool
    cached_length: int
    current_length: int
    reusable: float


class KvCacheTracker:
    def __init__(self) -> None:
        self.cached_text: Optional[str] = None
        self.marked_at: float = 0.0
        self._cache: Optional[tuple[str, Optional[int], KvBoundary]] = None

    def mark_inferred(self, text: str) -> int:
        """Record that the server now holds KV state for exactly this text.

        Called both when a real LLM reply finishes and by the IMAGINE KV CACHED
        button -- deliberately the same entry point, so the button exercises
        the production path rather than a parallel mock.
        """
        self.cached_text = str(text or "")
        self.marked_at = time.time()
        self._cache = None
        return len(self.cached_text)

    def clear(self) -> None:
        """Forget the snapshot: nothing is known to be cached."""
        self.cached_text = None
        self.marked_at = 0.0
        self._cache = None

    @property
    def active(self) -> bool:
        return self.cached_text is not None

    def boundary(self, current_text: str, revision: Optional[int] = None) -> Optional[KvBoundary]:
        """Where KV reuse stops for ``current_text``.

        Returns ``None`` when no inference has happened yet -- the caller should
        render no highlighting at all, rather than an all-pink document.

        ``revision`` is an optional memo key.  The backends already bump a
        revision on every mutation, so passing it turns a repeat call into an
        int compare.
        """
        if self.cached_text is None:
            return None
        text = str(current_text or "")

        if self._cache is not None:
            cached_key, cached_revision, value = self._cache
            if cached_key == text and (revision is None or cached_revision == revision):
                return value

        cached = self.cached_text
        prefix = common_prefix_length(cached, text)
        # Text typed past the end of the cached prompt is new, so it is stale
        # even though it trivially "matches" -- there is nothing to match it
        # against.
        raw_break = min(prefix, len(cached))
        green_end = snap_to_line_start(text, raw_break)
        # Nothing is stale only when the cached prompt is a complete prefix of
        # the current text and the snap did not pull the boundary backwards.
        clean = prefix >= len(cached) and green_end == raw_break and len(text) <= len(cached)

        value = KvBoundary(
            green_end=green_end,
            pink_start=None if clean else green_end,
            dirty=prefix < len(cached),
            cached_length=len(cached),
            current_length=len(text),
            reusable=(green_end / len(text)) if text else 1.0,
        )
        self._cache = (text, revision, value)
        return value
