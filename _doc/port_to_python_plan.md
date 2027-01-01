# Port to Python: Implementation Plan

## Goal

Produce a **behavioral port** of the JS backend (`/js/js/`) in Python, using the Rust implementation (`/rust/core/src/`) as a correctness reference. This is not a redesign — it is a direct translation that preserves all existing optimizations: lazy PieceTable cache, string-backed GapBuffer, head-index SyncPump deque, and lazy structural scanning.

---

## Source Priority

When logic diverges between JS and Rust:
1. **JS is the behavioral spec** — match it exactly
2. **Rust is the correctness oracle** — use it to resolve ambiguities
3. **If both agree, port it** — if they differ, flag it in a comment
4. visual style - no need to be per pixel same as js and no need same font/styles, just keep it clean and simple as chosen library do. 
---

## File-by-File Port Plan

### `py/src/gap_buffer.py`
**Source:** `/js/js/slot-backend.js` `class GapBuffer`

```python
class GapBuffer:
    def __init__(self, initial: str = ""):
        self.text = initial

    @property
    def length(self) -> int:
        return len(self.text)

    def move_gap(self, _pos: int) -> None:
        pass  # unused in string-backed version

    def splice(self, pos: int, delete_count: int, insert: str) -> None:
        length = len(self.text)
        pos = max(0, min(pos, length))
        delete_count = max(0, min(delete_count, length - pos))
        if delete_count == 0 and not insert:
            return
        self.text = self.text[:pos] + insert + self.text[pos + delete_count:]

    def set(self, text: str) -> None:
        self.text = text

    def __str__(self) -> str:
        return self.text
```

**Key decision:** Use plain `str`, not `array.array` or `bytearray`. This mirrors  chrome V8-style lazy concat semantics in CPython (`str.__add__` is optimized).

---

### `py/src/position_shift_index.py`
**Source:** `rust/core/src/piece_table.rs` `struct PositionShiftIndex`

```python
class PositionShiftIndex:
    def __init__(self):
        self.size = 0
        self.tree: list[int] = [0] * 2

    def reset(self, size: int) -> None:
        self.size = size
        self.tree = [0] * (size + 2)

    def add_suffix(self, index: int, delta: int) -> None:
        if delta == 0 or index >= self.size:
            return
        cursor = index + 1
        while cursor < len(self.tree):
            self.tree[cursor] += delta
            cursor += cursor & -cursor

    def at(self, index: int) -> int:
        total = 0
        cursor = index + 1
        while cursor > 0 and cursor < len(self.tree):
            total += self.tree[cursor]
            cursor -= cursor & -cursor
        return total
```

**Note:** Preserves Rust's `cursor & -cursor` Fenwick idiom exactly.

---

### `py/src/piece_table.py`
**Source:** `js/js/piece-backend.js` `class PieceTable` + Rust `PieceTable` cache semantics

```python
from __future__ import annotations
import random
from dataclasses import dataclass, field
from typing import Optional, List

@dataclass
class PieceNode:
    source: int  # 0 = original, 1 = additions
    chunk: int   # index into additions if source != 0
    start: int
    length: int
    size: int = 0
    priority: float = field(default_factory=random.random)
    left: Optional[PieceNode] = None
    right: Optional[PieceNode] = None

class PieceTable:
    def __init__(self, text: str = ""):
        self.original = text
        self.additions: list[str] = []
        self.root: Optional[PieceNode] = None
        self._dirty = True
        self._text_cache: Optional[str] = None
        self.reset(text)

    def reset(self, text: str) -> None:
        self.original = text
        self.additions.clear()
        self.root = PieceNode(0, 0, 0, len(text)) if text else None
        self._dirty = True

    def _invalidate(self) -> None:
        self._dirty = True
        self._text_cache = None

    def _node_size(self, node: Optional[PieceNode]) -> int:
        return node.size if node else 0

    def _update(self, node: Optional[PieceNode]) -> Optional[PieceNode]:
        if node:
            node.size = node.length + self._node_size(node.left) + self._node_size(node.right)
        return node

    def merge(self, left: Optional[PieceNode], right: Optional[PieceNode]) -> Optional[PieceNode]:
        if not left:
            return right
        if not right:
            return left
        if left.priority < right.priority:
            left.right = self.merge(left.right, right)
            return self._update(left)
        right.left = self.merge(left, right.left)
        return self._update(right)

    def split(self, node: Optional[PieceNode], index: int) -> tuple[Optional[PieceNode], Optional[PieceNode]]:
        if not node:
            return None, None
        left_size = self._node_size(node.left)
        piece_end = left_size + node.length

        if index < left_size:
            left, remainder = self.split(node.left, index)
            node.left = remainder
            return left, self._update(node)
        if index > piece_end:
            remainder, right = self.split(node.right, index - piece_end)
            node.right = remainder
            return self._update(node), right
        if index == left_size:
            left = node.left
            node.left = None
            return left, self._update(node)
        if index == piece_end:
            right = node.right
            node.right = None
            return self._update(node), right

        cut = index - left_size
        left_piece = PieceNode(node.source, node.chunk, node.start, cut)
        right_piece = PieceNode(node.source, node.chunk, node.start + cut, node.length - cut)
        return (
            self.merge(node.left, left_piece),
            self.merge(right_piece, node.right),
        )

    def replace(self, start: int, end: int, text: str) -> None:
        length = len(self.original) if not self.additions else sum(len(a) for a in self.additions) + len(self.original)
        start = max(0, min(start, length))
        end = max(start, min(end, length))

        before_and_cut, after = self.split(self.root, end)
        before, _removed = self.split(before_and_cut, start)

        insertion = None
        if text:
            self.additions.append(text)
            chunk = len(self.additions) - 1
            insertion = PieceNode(1, chunk, 0, len(text))

        self.root = self.merge(self.merge(before, insertion), after)
        self._invalidate()

    def slice(self, start: int, end: int) -> str:
        # Direct port of JS slice() logic
        ...

    def to_string(self) -> str:
        if self._dirty or self._text_cache is None:
            output: list[str] = []
            stack: list[PieceNode] = []
            node = self.root
            while stack or node:
                while node:
                    stack.append(node)
                    node = node.left
                node = stack.pop()
                source = self.original if node.source == 0 else self.additions[node.chunk]
                if node.start + node.length <= len(source):
                    output.append(source[node.start:node.start + node.length])
                node = node.right
            self._text_cache = "".join(output)
            self._dirty = False
        return self._text_cache

    @property
    def length(self) -> int:
        return self._node_size(self.root)
```

**Key optimizations preserved:**
- `_dirty` + `_text_cache` avoids repeated treap walks
- `to_string()` only on demand
- `replace()` invalidates cache

---

### `py/src/scanner.py`
**Source:** `js/js/piece-backend.js` + `rust/core/src/scanner.rs`

```python
import re
from dataclasses import dataclass
from typing import List

FENCE_RE = re.compile(r'^( {0,3})(`{3,})[ \t]*$')

@dataclass
class FencedBlock:
    id: str = ""
    open_start: int = 0
    open_end: int = 0
    body_start: int = 0
    body_end: int = 0
    close_start: int = 0
    close_end: int = 0
    fence_length: int = 0
    name: str = "Unnamed block"
    name_start: int | None = None
    name_end: int | None = None
    unnamed: bool = True
    mapping_valid: bool = False
    _index: int = 0

def scan_structure(text: str) -> list[FencedBlock]:
    # Direct port of JS scanStructure()
    lines = []
    start = 0
    while start <= len(text):
        newline = text.find("\n", start)
        physical_end = len(text) if newline == -1 else newline
        content_end = physical_end
        if content_end > start and text[content_end - 1] == "\r":
            content_end -= 1
        lines.append({"start": start, "end": content_end, "next": len(text) if newline == -1 else newline + 1, "text": text[start:content_end]})
        if newline == -1:
            break
        start = newline + 1

    found: list[FencedBlock] = []
    opening = None
    for index, line in enumerate(lines):
        trimmed = line["text"].strip()
        if not opening:
            match = re.match(r'^( {0,3})(`{3,})[ \t]*$', line["text"])
            if match:
                leading = match.group(1)
                fence = match.group(2)
                info = parse_fence_info(line["text"][match.end():])
                opening = {
                    "index": index,
                    "start": line["start"],
                    "end": line["end"],
                    "next": line["next"],
                    "leading": leading,
                    "fence": fence,
                    "fence_length": len(fence),
                    "line_start": line["start"],
                    "name": info.get("info", ""),
                    "has_name_line": bool(info.get("info")),
                }
        else:
            match = re.match(r'^( {0,3})(`{3,})[ \t]*$', line["text"])
            if match and match.group(2) == opening["fence"] and match.group(1) == opening["leading"]:
                body_start = opening["next"]
                body_end = line["start"]
                if body_end > body_start and text[body_end - 1] == "\n":
                    body_end -= 1
                found.append(FencedBlock(
                    id=f"block-{len(found) + 1}",
                    open_start=opening["start"],
                    open_end=opening["end"],
                    body_start=body_start,
                    body_end=body_end,
                    close_start=line["start"],
                    close_end=line["end"],
                    fence_length=opening["fence_length"],
                    name=opening["name"] or "Unnamed block",
                    unnamed=not opening["has_name_line"],
                    mapping_valid=True,
                    _index=index,
                ))
                opening = None

    return found

def parse_fence_info(rest: str) -> dict[str, str]:
    # Port of JS parseFenceInfo
    info = ""
    lang = ""
    rest = rest.strip()
    if rest:
        parts = rest.split(None, 1)
        lang = parts[0] if parts else ""
        if len(parts) > 1:
            info = parts[1].strip()
    return {"lang": lang, "info": info}

def assign_stable_ids(old_blocks: list[FencedBlock], next_blocks: list[FencedBlock], next_block_id: int) -> tuple[list[FencedBlock], int]:
    # Direct port of jsAG8 optimized version
    name_map: dict[str, list[int]] = {}
    for old_idx, old in enumerate(old_blocks):
        name_map.setdefault(old.name, []).append(old_idx)

    used = set()
    result = []
    for index, next_block in enumerate(next_blocks):
        candidate = None
        best_dist = float("inf")

        same_name = name_map.get(next_block.name)
        if same_name:
            for old_idx in same_name:
                if old_idx in used:
                    continue
                old = old_blocks[old_idx]
                distance = abs(old.open_start - next_block.open_start)
                if distance < best_dist:
                    best_dist = distance
                    candidate = old

        if not candidate and index < len(old_blocks) and old_blocks[index].id not in used:
            candidate = old_blocks[index]

        if not candidate:
            for old in old_blocks:
                if old.id not in used:
                    candidate = old
                    break

        block_id = candidate.id if candidate else f"block-{next_block_id}"
        used.add(block_id)
        nb = FencedBlock(
            id=block_id,
            open_start=next_block.open_start,
            open_end=next_block.open_end,
            body_start=next_block.body_start,
            body_end=next_block.body_end,
            close_start=next_block.close_start,
            close_end=next_block.close_end,
            fence_length=next_block.fence_length,
            name=next_block.name,
            name_start=next_block.name_start,
            name_end=next_block.name_end,
            unnamed=next_block.unnamed,
            mapping_valid=True,
            _index=index,
        )
        result.append(nb)

    return result, next_block_id + len(next_blocks)
```

**Key optimizations preserved:**
- `name_map` dict lookup (jsAG8 approach)
- `next_block_id` auto-increment for new blocks
- `parse_fence_info` for lang/info extraction

---

### `py/src/slot_model.py`
**Source:** `js/js/slot-backend.js` `class SlotModel` + Rust `SlotModel`

```python
from __future__ import annotations
from typing import Callable, Any
from dataclasses import dataclass, field
from collections.abc import MutableMapping, MutableSequence

@dataclass
class ModelEvent:
    event_type: str = ""
    slot_id: str = ""
    slot_revision: int = 0
    doc_revision: int = 0

class SlotModel:
    def __init__(self):
        self.slots: MutableMapping[str, Slot] = {}
        self.order: MutableSequence[str] = []
        self.doc_revision: int = 0
        self.seq: int = 0
        self.listeners: list[Callable[[ModelEvent], None]] = []
        self.tx_depth: int = 0
        self.tx_events: list[ModelEvent] = []

    def on(self, fn: Callable[[ModelEvent], None]) -> Callable[[], None]:
        self.listeners.append(fn)
        return lambda: self.listeners.remove(fn)

    def transaction(self, fn: Callable[["SlotModel"], None]) -> None:
        self.tx_depth += 1
        try:
            fn(self)
        finally:
            self.tx_depth -= 1
            if self.tx_depth == 0:
                self._flush_events()

    def _flush_events(self) -> None:
        if not self.tx_events:
            return
        events = self.tx_events[:]
        self.tx_events.clear()
        for event in events:
            for listener in self.listeners:
                listener(event)

    def emit(self, event_type: str, slot_id: str, slot_revision: int) -> None:
        self.doc_revision += 1
        self.tx_events.append(ModelEvent(event_type, slot_id, slot_revision, self.doc_revision))
        if self.tx_depth == 0:
            self._flush_events()

    def alloc_id(self) -> str:
        self.seq += 1
        return f"s{self.seq}"

    def get(self, id: str) -> Slot | None:
        return self.slots.get(id)

    def ordered(self) -> list[Slot]:
        return [self.slots[id] for id in self.order if id in self.slots]

    def create_slot(self, spec: dict[str, Any], index: int | None = None) -> str:
        id = self.alloc_id()
        slot = Slot(id, spec)
        self.slots[id] = slot
        if index is None:
            index = len(self.order)
        self.order.insert(index, id)
        self.emit("created", id, slot.revision)
        return id

    def remove_slot(self, id: str) -> None:
        if id not in self.slots:
            return
        del self.slots[id]
        self.order = [x for x in self.order if x != id]
        self.emit("deleted", id, 0)

    def set_content(self, id: str, text: str, content_is_empty: bool | None = None) -> None:
        s = self.slots[id]
        s.set_text(text)
        if content_is_empty is not None:
            s.content_is_empty = content_is_empty
        self.emit("content", id, s.revision)

    def splice_content(self, id: str, off: int, del: int, ins: str) -> None:
        s = self.slots[id]
        s.splice(off, del, ins)
        self.emit("content", id, s.revision)

    def append_content(self, id: str, suffix: str) -> None:
        s = self.slots[id]
        s.append(suffix)
        self.emit("content", id, s.revision)

    def set_name(self, id: str, name: str, has_name_line: bool = True) -> None:
        s = self.slots[id]
        s.name = name
        s.has_name_line = has_name_line
        s.revision += 1
        self.emit("name", id, s.revision)

    def set_order(self, ids: list[str]) -> None:
        self.order = list(ids)
        self.emit("reordered", "", 0)

    def revision_map(self) -> dict[str, int]:
        return {id: s.revision for id, s in self.slots.items()}
```

---

### `py/src/slot.py`
**Source:** `js/js/slot-backend.js` `class Slot`

```python
from dataclasses import dataclass, field
from typing import Any

@dataclass
class Slot:
    id: str
    kind: str = ""
    name: str = ""
    has_name_line: bool = True
    role: str = "code"
    open_line: str = "```"
    closed: bool = True
    close_line: str = "```"
    content_is_empty: bool = True
    status: str = "idle"
    revision: int = 0
    buf: GapBuffer = field(default_factory=GapBuffer)
    cache: str = ""
    _dirty: bool = False

    def __post_init__(self):
        if not self.cache:
            self.cache = str(self.buf)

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
        return len(self.cache)

    def set_text(self, t: str) -> None:
        self.buf.set(t)
        self.cache = t
        self._dirty = False
        self.content_is_empty = t == ""
        self.revision += 1

    def splice(self, off: int, del: int, ins: str) -> None:
        length = len(self.cache)
        off = max(0, min(off, length))
        del = max(0, min(del, length - off))
        if del == 0 and not ins:
            return
        self.buf.splice(off, del, ins)
        self.cache = self.cache[:off] + ins + self.cache[off + del:]
        self.content_is_empty = len(self.cache) == 0
        self.revision += 1

    def append(self, suffix: str) -> None:
        self.splice(len(self.cache), 0, suffix)
```

**Note:** `cache` is eagerly updated on `splice()`, matching jsAG8. `_dirty` only matters if `text` is read without `splice()` in between.

---

### `py/src/sync_pump.py`
**Source:** `js/js/slot-backend.js` `class SyncPump` + Rust `SyncPump`

```python
from __future__ import annotations
from dataclasses import dataclass, field
from typing import Callable, Any
from .slot_model import SlotModel, Slot

@dataclass
class PumpOp:
    class Append:
        def __init__(self, slot_id: str, text: str):
            self.slot_id = slot_id
            self.text = text
    class Splice:
        def __init__(self, slot_id: str, start: int, delete_count: int, insert: str):
            self.slot_id = slot_id
            self.start = start
            self.delete_count = delete_count
            self.insert = insert

def _delta_bytes(op: PumpOp) -> int:
    if isinstance(op, PumpOp.Append):
        return len(op.text) + 16
    return len(op.insert) + 16

class SyncPump:
    def __init__(self, model: SlotModel, max_queue: int = 512, max_queue_bytes: int = 128 * 1024, max_batch_bytes: int = 16 * 1024, scheduler: Callable[[Callable[[], None]], None] | None = None):
        self.model = model
        self.max_queue = max_queue
        self.max_queue_bytes = max_queue_bytes
        self.max_batch_bytes = max_batch_bytes
        self.scheduler = scheduler
        self.queue: list[PumpOp] = []
        self.head: int = 0
        self.queued_bytes: int = 0
        self.scheduled: bool = False
        self.disposed: bool = False
        self.stats = {
            "offered": 0, "dropped": 0, "flushes": 0,
            "applied": 0, "coalesced_away": 0,
            "peak_depth": 0, "last_batch_raw": 0, "last_batch_ops": 0,
        }

    @property
    def depth(self) -> int:
        return len(self.queue) - self.head

    @property
    def pending_bytes(self) -> int:
        return self.queued_bytes

    def can_offer(self, bytes: int) -> bool:
        return not self.disposed and self.depth < self.max_queue and self.queued_bytes + bytes <= self.max_queue_bytes

    def offer(self, op: PumpOp) -> bool:
        self.stats["offered"] += 1
        bytes = _delta_bytes(op)
        if not self.can_offer(bytes):
            self.stats["dropped"] += 1
            return False
        self.queue.append(op)
        self.queued_bytes += bytes
        if self.depth > self.stats["peak_depth"]:
            self.stats["peak_depth"] = self.depth
        self.schedule()
        return True

    def schedule(self) -> None:
        if self.scheduled or self.disposed:
            return
        self.scheduled = True
        run = lambda: (setattr(self, "scheduled", False), self.drain())
        if self.scheduler:
            self.scheduler(run)
        # else: bench mode calls drain() directly

    def drain(self) -> int:
        depth = self.depth
        if not depth:
            return 0
        merged: list[PumpOp] = []
        raw = 0
        batch_bytes = 0
        while self.head < len(self.queue) and batch_bytes < self.max_batch_bytes:
            d = self.queue[self.head]
            self.head += 1
            raw += 1
            bytes = _delta_bytes(d)
            self.queued_bytes -= bytes
            batch_bytes += bytes
            last = merged[-1] if merged else None
            if isinstance(d, PumpOp.Append) and isinstance(last, PumpOp.Append) and d.slot_id == last.slot_id:
                last.text += d.text
            else:
                merged.append(d)

        if self.head > 128 and self.head > len(self.queue) / 2:
            self.queue = self.queue[self.head:]
            self.head = 0

        self.stats["coalesced_away"] += raw - len(merged)

        # Apply inside a transaction (mirrors JS model.apply_merged_ops)
        self.model.transaction(lambda: self._apply(merged))

        self.stats["applied"] += sum(1 for _ in merged)  # actual applied counted in _apply
        self.stats["flushes"] += 1
        self.stats["last_batch_raw"] = raw
        self.stats["last_batch_ops"] = len(merged)
        return len(merged)

    def _apply(self, merged: list[PumpOp]) -> None:
        for d in merged:
            if isinstance(d, PumpOp.Append):
                slot = self.model.get(d.slot_id)
                if slot:
                    slot.append(d.text)
                    self.model.emit("content", d.slot_id, slot.revision)
            elif isinstance(d, PumpOp.Splice):
                slot = self.model.get(d.slot_id)
                if slot:
                    slot.splice(d.start, d.delete_count, d.insert)
                    self.model.emit("content", d.slot_id, slot.revision)

    def dispose(self) -> None:
        self.disposed = True
        self.queue.clear()
        self.head = 0
        self.queued_bytes = 0
```

**Key optimizations preserved:**
- Head-index deque (`self.head` + `self.queue[self.head:]` compact)
- `can_offer()` pre-check in `apply_edit` before allocating `PumpOp.Splice`
- Append coalescing in `drain()`
- Transaction-wrapped apply with event emission

---

### `py/src/slot_backend.py`
**Source:** `js/js/slot-backend.js` `class SlotBackend` + Rust `SlotBackend`

```python
from __future__ import annotations
from dataclasses import dataclass, field
from typing import Callable, Any
from .slot_model import SlotModel, Slot, ModelEvent
from .sync_pump import SyncPump, PumpOp
from .scanner import scan_structure, build_layout  # assuming build_layout returns Layout dataclass

@dataclass
class LayoutSeg:
    slot_id: str
    kind: str  # "name", "fenceOpen", "content", "fenceClose", "prose"
    start: int
    end: int

@dataclass
class Layout:
    text: str
    segs: list[LayoutSeg]

def build_layout(ordered: list[Slot]) -> Layout:
    # Direct port of Rust build_layout, returns Layout
    ...

class SlotBackend:
    def __init__(self):
        self.name = "SyncPump (slot)"
        self.model = SlotModel()
        self.pump = SyncPump(self.model)
        self.structure_cb: Callable[..., None] | None = None
        self.pending_edits: int = 0
        self.stats = {"applied": 0, "dropped": 0, "ops": 0, "coalesced": 0}
        self._listener_unsub: Callable[[], None] | None = None
        self._cached_layout: Layout | None = None
        self._cached_rev: int = -1

    def _ensure_listener(self) -> None:
        if self._listener_unsub:
            self._listener_unsub()
            self._listener_unsub = None
        if self.structure_cb:
            def on_event(event: ModelEvent) -> None:
                if event.event_type in ("created", "deleted", "reordered", "name"):
                    self.structure_cb(self.scan())
            self._listener_unsub = self.model.on(on_event)

    def reset(self, text: str) -> None:
        self.model.transaction(lambda model: [
            model.remove_slot(id) for id in list(model.order)
        ] + [
            model.create_slot(spec) for spec in parse_document(text)
        ])
        self._cached_rev = -1

    def text(self) -> str:
        if self._cached_layout and self._cached_rev == self.model.doc_revision:
            return self._cached_layout.text
        return self.text_const()

    def text_const(self) -> str:
        ordered = self.model.ordered()
        layout = build_layout(ordered)
        self._cached_layout = layout
        self._cached_rev = self.model.doc_revision
        return layout.text

    def scan(self) -> list[FencedBlock]:
        ordered = self.model.ordered()
        if not self._cached_layout or self._cached_rev != self.model.doc_revision:
            self._cached_layout = build_layout(ordered)
            self._cached_rev = self.model.doc_revision
        layout = self._cached_layout
        segs = layout.segs
        # ... map segs to FencedBlock list, same as Rust scan()
        return blocks

    def apply_edit(self, start: int, end: int, inserted: str) -> dict[str, Any]:
        self.pump.drain()
        self.stats["ops"] += 1

        ordered = self.model.ordered()
        layout = build_layout(ordered)
        segs = layout.segs

        touches_name = any(
            (s.kind == "name" and start <= s.end and end >= s.start) or
            (s.kind in ("fenceOpen", "fenceClose") and start <= s.end + 1 and end >= s.start - 1)
            for s in segs
        )

        if touches_name:
            cur = layout.text
            new_text = cur[:start] + inserted + cur[end:]
            self.reconcile(new_text)
            return {"start": start, "end": end, "inserted": inserted, "removed": cur[start:end], "delta": len(inserted) - (end - start), "ok": True}

        local = self._map_flat_to_slot(layout, start, end)
        slot_id, map_start, map_del = (local.slot_id, local.start, local.del_len) if local else (self.model.order[0] if self.model.order else "", max(0, start), end - start)

        if not self.pump.can_offer(len(inserted) + 16):
            self.stats["dropped"] += 1
            ok = False
        else:
            self.pump.offer(PumpOp.Splice(slot_id, map_start, map_del, inserted))
            ok = True

        self.pump.drain()
        self.stats["applied"] = self.pump.stats["applied"]
        self.stats["dropped"] = self.pump.stats["dropped"]
        self.stats["coalesced"] = self.pump.stats["coalesced_away"]

        return {"start": start, "end": end, "inserted": inserted, "removed": "", "delta": len(inserted) - (end - start), "ok": ok}

    def reconcile(self, source_text: str) -> None:
        # Port of Rust reconcile() using plan_reconcile
        ...

    def on_structure(self, cb: Callable[..., None]) -> None:
        self.structure_cb = cb
        self._ensure_listener()

    def stats(self) -> dict[str, Any]:
        s = dict(self.stats)
        s.update(self.pump.stats)
        return s
```

**Key optimizations preserved:**
- `can_offer()` pre-check avoids `PumpOp.Splice` allocation on rejected offers
- `scan()` reuses `_cached_layout` when `doc_revision` matches
- Lazy listener registration via `_ensure_listener()`

---

### `py/src/piece_backend.py`
**Source:** `js/js/piece-backend.js` + Rust lazy refresh

```python
from __future__ import annotations
from typing import Callable, Any
from dataclasses import dataclass
from .piece_table import PieceTable
from .scanner import scan_structure, assign_stable_ids, FencedBlock

@dataclass
class EditResult:
    start: int
    end: int
    inserted: str
    removed: str
    delta: int
    ok: bool

class PieceBackend:
    def __init__(self):
        self.name = "PieceTable (direct)"
        self.model = PieceTable("")
        self.position_shifts = PositionShiftIndex()
        self.blocks: list[FencedBlock] = []
        self.next_block_id: int = 1
        self.revision: int = 0
        self.structure_cb: Callable[..., None] | None = None
        self.stats = {"applied": 0, "dropped": 0, "ops": 0, "coalesced": 0}
        self._dirty: bool = False

    def reset(self, text: str) -> None:
        self.model.reset(text)
        self.blocks = assign_stable_ids([], scan_structure(text), self.next_block_id)
        self.position_shifts.reset(len(self.blocks))
        self._dirty = False
        self.revision += 1

    def text(self) -> str:
        return self.model.to_string()

    def scan(self) -> list[FencedBlock]:
        if self._dirty:
            self._refresh_ranges()
            self._dirty = False
        return self.blocks

    def on_structure(self, cb: Callable[..., None]) -> None:
        self.structure_cb = cb

    def apply_edit(self, edit: dict[str, Any]) -> EditResult:
        start, end, inserted = edit["start"], edit["end"], edit["inserted"]
        length = len(self.model)
        s = max(0, min(start, length))
        e = max(s, min(end, length))
        removed = self.model.slice(s, e)
        self.model.replace(s, e, inserted)

        self.revision += 1
        self.stats["applied"] += 1
        self.stats["ops"] += 1

        # Lazy position shift (jsAG8 approach, not full refresh)
        if self.blocks and (s != e or inserted):
            ins_len = len(inserted)
            for b in self.blocks:
                b.open_start = self._transform(b.open_start, s, e, ins_len)
                b.open_end = self._transform(b.open_end, s, e, ins_len)
                b.body_start = self._transform(b.body_start, s, e, ins_len)
                b.body_end = self._transform(b.body_end, s, e, ins_len)
                if b.name_start is not None:
                    b.name_start = self._transform(b.name_start, s, e, ins_len)
                if b.name_end is not None:
                    b.name_end = self._transform(b.name_end, s, e, ins_len)

        self._dirty = True
        delta = len(inserted) - (e - s)
        return EditResult(s, e, inserted, removed, delta, True)

    def _transform(self, pos: int, s: int, e: int, ins_len: int) -> int:
        if pos < s:
            return pos
        if pos < e:
            return s + ins_len
        return pos + ins_len - (e - s)

    def _refresh_ranges(self) -> None:
        found = scan_structure(self.model.to_string())
        self.blocks = assign_stable_ids(self.blocks, found, self.next_block_id)[0]
        self.position_shifts.reset(len(self.blocks))
```

**Key optimizations preserved:**
- `_dirty` flag + lazy `_refresh_ranges` in `scan()`
- `apply_edit()` does O(B) position shift instead of full re-scan
- `PieceTable.to_string()` cached

---

### `py/bench/run.py`
**Source:** `js/bench/run.js` + Rust `benchmark.rs`

```python
#!/usr/bin/env python3
import json, time, os, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "src"))

from slot_backend import SlotBackend
from piece_backend import PieceBackend

SAMPLE = '# SingleText demo\n\nOverview\n```\nType here. Each edit is patched into the shared document without reparsing.\n```\n\nPerformance notes\n```\nThe source and block editors are projections over one swappable sync backend.\n```\n\n```\nThis block is unnamed because a blank line sits before its opening fence.\n```\n'

def build_tokens(token_count: int) -> list[str]:
    snippets = [
        '  console.log("Processing batch chunk...");\n',
        '  const status = await db.save();\n',
        '  if (!status.ok) throw new Error("Sync failed");\n',
        '  // stream token update inside buffer\n',
        '  let revised = model.serialize();\n',
        '  return revised;\n',
    ]
    tokens = []
    si = 0
    while len(tokens) < token_count:
        for ch in snippets[si % len(snippets)]:
            tokens.append(ch)
            if len(tokens) >= token_count:
                break
        si += 1
    return tokens

def measure_pass(kind: str, scenario: str, tokens: list[str]) -> dict:
    backend = SlotBackend() if kind == "slot" else PieceBackend()
    backend.reset(SAMPLE)
    producers = 5 if scenario == "llm5" else 1
    blocks = backend.scan()
    offsets = [blocks[p].body_end if p < len(blocks) else len(backend.text()) for p in range(producers)]

    ops = 0
    offer_false = 0
    t0 = time.perf_counter()

    if scenario == "firehose":
        off = offsets[0]
        for i, token in enumerate(tokens):
            r = backend.apply_edit({"start": off, "end": off, "inserted": token})
            ops += 1
            if not r["ok"]:
                offer_false += 1
        backend.pump.drain() if hasattr(backend, "pump") else None
    elif scenario == "llm5":
        for i, token in enumerate(tokens):
            off = offsets[i % producers]
            r = backend.apply_edit({"start": off, "end": off, "inserted": token})
            ops += 1
            if not r["ok"]:
                offer_false += 1
        backend.pump.drain() if hasattr(backend, "pump") else None
    else:
        off = offsets[0]
        for i, token in enumerate(tokens):
            r = backend.apply_edit({"start": off, "end": off, "inserted": token})
            ops += 1
            if not r["ok"]:
                offer_false += 1
        backend.pump.drain() if hasattr(backend, "pump") else None

    wall = time.perf_counter() - t0
    return {
        "scenario": scenario,
        "backend": backend.name,
        "wall_ms": wall * 1000,
        "ops": ops,
        "ops_per_ms": ops / (wall * 1000) if wall > 0 else 0,
        "applied": backend.stats.get("applied", 0),
        "dropped": backend.stats.get("dropped", 0),
        "coalesced": backend.stats.get("coalesced", 0),
        "final_len": len(backend.text()),
        "offer_false": offer_false if offer_false else None,
    }

def main():
    argv = sys.argv[1:]
    tokens = 4000
    scenario = "all"
    run_backend = True
    output_dir = "benchmark_results"

    i = 0
    while i < len(argv):
        if argv[i] == "--tokens":
            tokens = int(argv[i + 1])
            i += 2
        elif argv[i] == "--scenario":
            scenario = argv[i + 1]
            i += 2
        elif argv[i] == "--all":
            run_backend = True
            i += 1
        elif argv[i] == "--backend":
            run_backend = True
            i += 1
        elif argv[i] == "--output":
            output_dir = argv[i + 1]
            i += 2
        else:
            i += 1

    os.makedirs(output_dir, exist_ok=True)
    backend_results = []

    if run_backend:
        scenarios = ["typing", "llm1", "llm5", "firehose", "swap"] if scenario == "all" else [scenario]
        for sc in scenarios:
            print(f"\n── Backend benchmark: {sc} ({tokens} tokens) ──")
            for kind in ("piece", "slot"):
                best = None
                sum_wall = 0.0
                reps = 5
                tokens_list = build_tokens(tokens)
                for _ in range(reps):
                    res = measure_pass(kind, sc, tokens_list)
                    sum_wall += res["wall_ms"]
                    if best is None or res["wall_ms"] < best["wall_ms"]:
                        best = res
                if best:
                    best["ops_per_ms"] = best["ops"] / (sum_wall / reps / 1000) if sum_wall > 0 else 0
                    print(f"[{best['backend']}]\n  wall best: {best['wall_ms']:.2f} ms\n  ops      : {best['ops']}\n  ops/ms   : {best['ops_per_ms']:.1f}\n  finalLen : {best['final_len']}\n")
                    backend_results.append(best)

    report = {
        "timestamp": str(int(time.time())),
        "platform": f"{sys.platform}-{sys.version}",
        "backend_results": backend_results,
    }
    out_path = os.path.join(output_dir, f"benchmark_{report['timestamp']}.json")
    with open(out_path, "w") as f:
        json.dump(report, f, indent=2)
    print(f"\nJSON saved to: {out_path}")

if __name__ == "__main__":
    main()
```

**Benchmark compatibility:**
- Same `performance.now()` equivalent: `time.perf_counter()`
- Same JSON schema, same scenario names, same metrics
- Run command: `cd /py/bench && python run.py`

---

## Cross-Cutting Concerns

### Parity with Rust/JS
- Every Python backend method (`text()`, `scan()`, `apply_edit()`, `stats()`) must mirror the JS interface exactly
- Run cross-backend parity test: same edits → same `text()` after each step

### Python-specific optimizations
1. **`str` concat is fine** for small slots (<500 chars). Profile before switching to `bytearray`.
2. **`list.pop(0)` vs `collections.deque`**: Use `list` with head-index (already in SyncPump). Only switch to `deque` if profiling shows it hot.
3. **Treap recursion**: max depth ≈ log₂(4000) ≈ 12, well within Python's 1000 limit.

### Testing
- Mirror Rust `test_sync_backends.rs` 1:1
- Add Python-only tests for `can_offer()` pre-check behavior
- Use `pytest`, not `unittest`, for brevity

---

## Success Criteria

| Criterion | Target | Verification |
|-----------|--------|--------------|
| Correctness | All 16 Rust parity tests pass | `pytest py/tests -v` |
| PieceTable perf | < 20ms for 4000-edit typing | `python py/bench/run.py` |
| SyncPump perf | < 30ms for 4000-edit typing | `python py/bench/run.py` |
| JSON output | Valid schema matching JS/Rust | `compare_bench.py` ingests it |
| Code quality | Every function has a docstring | `pylint py/src` |

---

## File Inventory

```
/py/
  src/
    __init__.py
    gap_buffer.py
    position_shift_index.py
    piece_table.py
    scanner.py
    slot.py
    slot_model.py
    sync_pump.py
    slot_backend.py
    piece_backend.py
  bench/
    run.py
    benchmark_results/
  tests/
    test_piece_table.py
    test_slot_backend.py
    test_backend_parity.py
  port_to_python_plan.md  ← this file
```

---

## Next Actions

1. Implement `gap_buffer.py`, `position_shift_index.py`, `piece_table.py` in one pass
2. Write parity tests immediately (TDD)
3. Implement `scanner.py`, `slot_model.py`, `slot_backend.py`
4. Implement `piece_backend.py`
5. Implement `bench/run.py`
6. Run cross-language comparison
