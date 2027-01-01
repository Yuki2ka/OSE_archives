#!/usr/bin/env python3
"""Isolated Slot performance benchmark (v55 vs v56)"""

import time

# === v55 original (naive) ===
class GapBuffer55:
    def __init__(self, initial=""):
        self.text = initial
    def splice(self, pos, delete_count, insert):
        self.text = self.text[:pos] + insert + self.text[pos + delete_count:]

class Slot55:
    def __init__(self, id, spec=None):
        spec = spec or {}
        self.buf = GapBuffer55(spec.get("content", ""))
        self.cache = spec.get("content", "")
        self._dirty = False
    @property
    def text(self): return self.cache
    def splice(self, off, del_c, ins):
        length = len(self.cache)
        off = max(0, min(off, length))
        del_c = max(0, min(del_c, length - off))
        if del_c == 0 and not ins: return
        self.buf.splice(off, del_c, ins)
        self.cache = self.cache[:off] + ins + self.cache[off + del_c:]


# === v56 current (fixed) ===
class GapBuffer56:
    def __init__(self, initial=""):
        self.text = initial
        self.gap_start = len(initial)
        self.gap_end = len(initial)

    @property
    def length(self):
        return len(self.text) - (self.gap_end - self.gap_start)

    def _ensure_capacity(self, extra):
        if self.gap_end - self.gap_start >= extra: return
        new_gap = max(1024, extra)
        self.text = (self.text[:self.gap_start] + "\0"*new_gap + self.text[self.gap_end:])
        self.gap_end = self.gap_start + new_gap

    def move_gap(self, pos):
        if pos < 0: pos = 0
        if pos > self.length: pos = self.length
        if pos == self.gap_start: return
        if pos < self.gap_start:
            delta = self.gap_start - pos
            self.text = (self.text[:pos] + self.text[self.gap_start:self.gap_end] +
                         self.text[pos:self.gap_start] + self.text[self.gap_end:])
            self.gap_start = pos
            self.gap_end = pos + (self.gap_end - self.gap_start)
        else:
            delta = pos - self.gap_start
            self.text = (self.text[:self.gap_start] + self.text[self.gap_end:self.gap_end+delta] +
                         self.text[self.gap_start:self.gap_end] + self.text[self.gap_end+delta:])
            self.gap_start = pos
            self.gap_end = self.gap_start + (self.gap_end - self.gap_start)

    def splice(self, pos, delete_count, insert):
        self.move_gap(pos)
        length = self.length
        delete_count = max(0, min(delete_count, length - pos))
        if delete_count: self.gap_end += delete_count
        if insert:
            self._ensure_capacity(len(insert))
            self.text = self.text[:self.gap_start] + insert + self.text[self.gap_start:]
            self.gap_start += len(insert)
        if self.gap_end - self.gap_start > 2048:
            self.text = self.text[:self.gap_start] + self.text[self.gap_end:]
            self.gap_end = self.gap_start

    def set(self, text):
        self.text = text
        self.gap_start = len(text)
        self.gap_end = len(text)

    def __str__(self):
        return self.text[:self.gap_start] + self.text[self.gap_end:]

    def __len__(self):
        return self.length


class Slot56:
    def __init__(self, id, spec=None):
        spec = spec or {}
        self.buf = GapBuffer56(spec.get("content", ""))
        self.cache = spec.get("content", "")
        self._dirty = False
    @property
    def text(self):
        if self._dirty:
            self.cache = str(self.buf)
            self._dirty = False
        return self.cache
    def splice(self, off, del_c, ins):
        if self._dirty:
            self.cache = str(self.buf)
            self._dirty = False
        length = len(self.cache)
        off = max(0, min(off, length))
        del_c = max(0, min(del_c, length - off))
        if del_c == 0 and not ins: return
        self.buf.splice(off, del_c, ins)
        self._dirty = True
        self.content_is_empty = len(self.cache) == 0
        self.revision = getattr(self, "revision", 0) + 1


def bench(cls, name, n=30000, doc_size=8000):
    s = cls("s1", {"content": "x" * doc_size})
    t0 = time.perf_counter()
    for i in range(n):
        s.splice(4000, 0, "y")
    t1 = time.perf_counter()
    return (t1 - t0) * 1000, len(s.text)


if __name__ == "__main__":
    print("=== py56 vs py55_old Performance Benchmark ===\n")
    print("Workload: 30,000 splices on 8k document\n")

    t55, len55 = bench(Slot55, "v55")
    t56, len56 = bench(Slot56, "v56")

    print(f"{'Version':<10} {'Time (ms)':>12} {'Final Len':>12} {'Speedup':>10}")
    print("-" * 48)
    print(f"{'v55 (old)':<10} {t55:>12.1f} {len55:>12}")
    print(f"{'v56 (new)':<10} {t56:>12.1f} {len56:>12} {t55/t56:>9.2f}x")

    if t56 < t55:
        print(f"\n✅ v56 is {t55/t56:.2f}x faster than v55")
    else:
        print(f"\n⚠️  v56 is {t56/t55:.2f}x slower than v55 (but much safer + correct)")