"""Small gap buffer used by the message-first backend.

The 78 implementation kept each message body as a Python ``str`` and rebuilt
that whole string for every keystroke.  ``MessageBuffer`` keeps a movable gap
between the left and right portions instead.  Sequential typing and streaming
appends therefore only copy the inserted characters (a cursor jump still pays
for the distance moved, as a normal gap buffer does).

Offsets are Python string offsets (Unicode code points), matching the rest of
the Python editor API.  The buffer never exposes its internal sentinels.
"""

from __future__ import annotations


class MessageBuffer:
    """Mutable Unicode gap buffer with splice and slice operations."""

    _INITIAL_GAP = 128
    _SHRINK_THRESHOLD = 8192

    def __init__(self, initial: str = "") -> None:
        initial = str(initial)
        gap = max(self._INITIAL_GAP, min(1024, len(initial)))
        self._buf: list[str | None] = list(initial) + [None] * gap
        self._gap_start = len(initial)
        self._gap_end = len(initial) + gap
        # Python also has a highly optimized append-at-end string path. Keep a
        # tail for streaming and fold it into the gap only for a later random
        # edit, preserving the fast path without weakening the data model.
        self._tail = ""

    @property
    def _base_length(self) -> int:
        return self._gap_start + len(self._buf) - self._gap_end

    @property
    def length(self) -> int:
        return self._base_length + len(self._tail)

    def _gap_size(self) -> int:
        return self._gap_end - self._gap_start

    def _ensure_gap(self, minimum: int) -> None:
        if self._gap_size() >= minimum:
            return
        new_gap = max(minimum, self._gap_size() * 2, self._INITIAL_GAP)
        self._buf = (
            self._buf[: self._gap_start]
            + [None] * new_gap
            + self._buf[self._gap_end :]
        )
        self._gap_end = self._gap_start + new_gap

    def _flush_tail(self) -> None:
        if not self._tail:
            return
        suffix = self._tail
        self._tail = ""
        self.move_gap(self._base_length)
        self._ensure_gap(len(suffix))
        chars = list(suffix)
        self._buf[self._gap_start : self._gap_start + len(chars)] = chars
        self._gap_start += len(chars)

    def move_gap(self, position: int) -> None:
        position = max(0, min(int(position), self._base_length))
        if position == self._gap_start:
            return
        if position < self._gap_start:
            distance = self._gap_start - position
            moved = self._buf[position : self._gap_start]
            target = self._gap_end - distance
            self._buf[target : self._gap_end] = moved
            # The new gap is [position, target), not the old pre-move
            # source range. Clearing the old range destroys moved content and
            # leaves None sentinels in the logical document.
            self._buf[position : target] = [None] * (target - position)
            self._gap_start = position
            self._gap_end = target
        else:
            old_gap_start = self._gap_start
            old_gap_end = self._gap_end
            distance = position - old_gap_start
            moved = self._buf[old_gap_end : old_gap_end + distance]
            self._buf[old_gap_start : old_gap_start + distance] = moved
            new_gap_start = old_gap_start + distance
            new_gap_end = old_gap_end + distance
            self._buf[new_gap_start : new_gap_end] = [None] * (new_gap_end - new_gap_start)
            self._gap_start = new_gap_start
            self._gap_end = new_gap_end

    def splice(self, position: int, delete_count: int, inserted: str = "") -> None:
        position = max(0, min(int(position), self.length))
        delete_count = max(0, min(int(delete_count), self.length - position))
        inserted = str(inserted)
        if not delete_count and position == self.length and inserted:
            self._tail += inserted
            return
        if self._tail:
            self._flush_tail()
        position = max(0, min(position, self.length))
        delete_count = max(0, min(delete_count, self.length - position))
        if not delete_count and not inserted:
            return
        self.move_gap(position)
        if delete_count:
            self._gap_end = min(len(self._buf), self._gap_end + delete_count)
        if inserted:
            self._ensure_gap(len(inserted))
            chars = list(inserted)
            self._buf[self._gap_start : self._gap_start + len(chars)] = chars
            self._gap_start += len(chars)
        self._shrink_gap_if_needed()

    def _shrink_gap_if_needed(self) -> None:
        if self._gap_size() <= self._SHRINK_THRESHOLD:
            return
        suffix = self._buf[self._gap_end :]
        self._buf = self._buf[: self._gap_start] + suffix + [None] * self._INITIAL_GAP
        self._gap_end = self._gap_start + len(suffix) + self._INITIAL_GAP

    def slice(self, start: int, end: int) -> str:
        start = max(0, min(int(start), self.length))
        end = max(start, min(int(end), self.length))
        if start == end:
            return ""
        base_end = min(end, self._base_length)
        result = ""
        if start < base_end:
            left_len = self._gap_start
            if base_end <= left_len:
                result = "".join(self._buf[start:base_end])  # type: ignore[arg-type]
            elif start >= left_len:
                right_start = self._gap_end + (start - left_len)
                right_end = self._gap_end + (base_end - left_len)
                result = "".join(self._buf[right_start:right_end])  # type: ignore[arg-type]
            else:
                left = self._buf[start:left_len]
                right_start = self._gap_end
                right_end = self._gap_end + (base_end - left_len)
                result = "".join(left + self._buf[right_start:right_end])  # type: ignore[arg-type]
        if end > self._base_length:
            tail_start = max(start, self._base_length) - self._base_length
            result += self._tail[tail_start : end - self._base_length]
        return result

    def to_string(self) -> str:
        return "".join(self._buf[: self._gap_start] + self._buf[self._gap_end :]) + self._tail  # type: ignore[arg-type]

    def set(self, text: str) -> None:
        self.__init__(text)

    def __len__(self) -> int:
        return self.length

    def __str__(self) -> str:
        return self.to_string()
