from __future__ import annotations
from dataclasses import dataclass, field
from typing import Callable, Any
from .slot_model import SlotModel, Slot, ModelEvent


class PumpOp:
    @dataclass
    class Append:
        slot_id: str
        text: str

    @dataclass
    class Splice:
        slot_id: str
        start: int
        delete_count: int
        insert: str


def _delta_bytes(op: Any) -> int:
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
        self.queue: list[Any] = []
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

    def offer(self, op: Any) -> bool:
        self.stats["offered"] += 1
        bytes = _delta_bytes(op)
        if not self.can_offer(bytes):
            self.stats["dropped"] += 1
            return False
        # check again after calculating bytes to prevent overflow
        if self.queued_bytes + bytes > self.max_queue_bytes:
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

    def drain(self) -> int:
        depth = self.depth
        if not depth:
            return 0
        merged: list[Any] = []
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
            # Use collections.deque for O(1) left rotation in future refactor
            self.queue = self.queue[self.head:]
            self.head = 0

        self.stats["coalesced_away"] += raw - len(merged)

        self.model.transaction(lambda model: self._apply(merged))

        self.stats["applied"] += len(merged)
        self.stats["flushes"] += 1
        self.stats["last_batch_raw"] = raw
        self.stats["last_batch_ops"] = len(merged)
        return len(merged)

    def _apply(self, merged: list[Any]) -> None:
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
