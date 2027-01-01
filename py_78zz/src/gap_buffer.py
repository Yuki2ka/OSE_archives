"""Correct gap buffer used by SlotBackend.

The original Python 78 implementation mixed physical gap offsets with the
logical string while inserting into a moved gap. That could expose NUL gap
sentinels in a slot after a random-position splice. This implementation keeps
one explicit invariant: ``text[gap_start:gap_end]`` is always the gap and all
other characters are logical document content.
"""

from __future__ import annotations


class GapBuffer:
    _INITIAL_GAP = 128
    _SHRINK_THRESHOLD = 8192

    def __init__(self, initial: str = "") -> None:
        initial = str(initial)
        gap = max(self._INITIAL_GAP, min(1024, len(initial)))
        self.text = initial + "\0" * gap
        self.gap_start = len(initial)
        self.gap_end = len(initial) + gap

    @property
    def length(self) -> int:
        return len(self.text) - (self.gap_end - self.gap_start)

    def _gap_size(self) -> int:
        return self.gap_end - self.gap_start

    def _ensure_gap(self, minimum: int) -> None:
        if self._gap_size() >= minimum:
            return
        new_gap = max(minimum, self._gap_size() * 2, self._INITIAL_GAP)
        self.text = self.text[: self.gap_start] + "\0" * new_gap + self.text[self.gap_end :]
        self.gap_end = self.gap_start + new_gap

    def move_gap(self, pos: int) -> None:
        pos = max(0, min(int(pos), self.length))
        if pos == self.gap_start:
            return
        gap = self._gap_size()
        if pos < self.gap_start:
            # logical prefix + new gap + moved left-side suffix + old suffix
            self.text = self.text[:pos] + "\0" * gap + self.text[pos : self.gap_start] + self.text[self.gap_end :]
            self.gap_start = pos
            self.gap_end = pos + gap
        else:
            delta = pos - self.gap_start
            # old prefix + moved right-side prefix + new gap + old suffix
            self.text = self.text[: self.gap_start] + self.text[self.gap_end : self.gap_end + delta] + "\0" * gap + self.text[self.gap_end + delta :]
            self.gap_start = pos
            self.gap_end = pos + gap

    def splice(self, pos: int, delete_count: int, insert: str = "") -> None:
        pos = max(0, min(int(pos), self.length))
        delete_count = max(0, min(int(delete_count), self.length - pos))
        insert = str(insert)
        if not delete_count and not insert:
            return
        self.move_gap(pos)
        if delete_count:
            self.gap_end = min(len(self.text), self.gap_end + delete_count)
        if insert:
            self._ensure_gap(len(insert))
            self.text = self.text[: self.gap_start] + insert + self.text[self.gap_start :]
            self.gap_start += len(insert)
            self.gap_end += len(insert)
        if self._gap_size() > self._SHRINK_THRESHOLD:
            logical = self.text[: self.gap_start] + self.text[self.gap_end :]
            self.text = logical + "\0" * self._INITIAL_GAP
            self.gap_start = len(logical)
            self.gap_end = len(logical) + self._INITIAL_GAP

    def set(self, text: str) -> None:
        self.__init__(text)

    def __str__(self) -> str:
        return self.text[: self.gap_start] + self.text[self.gap_end :]

    def __len__(self) -> int:
        return self.length
