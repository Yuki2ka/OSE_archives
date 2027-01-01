from dataclasses import dataclass
from typing import Callable, Any, MutableMapping, MutableSequence

from .slot import Slot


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
        exc = None
        try:
            fn(self)
        except Exception as e:
            exc = e
        finally:
            self.tx_depth -= 1
            if self.tx_depth == 0 and exc is None:
                self._flush_events()
        if exc is not None:
            raise exc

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
        result = []
        for id in self.order:
            s = self.slots.get(id)
            if s is None:
                import logging
                logging.getLogger(__name__).warning("SlotModel.ordered: missing slot %s in order list", id)
                continue
            result.append(s)
        return result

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
        try:
            idx = self.order.index(id)
            self.order.pop(idx)
        except ValueError:
            pass
        self.emit("deleted", id, 0)

    def set_content(self, id: str, text: str, content_is_empty: bool | None = None) -> None:
        s = self.slots.get(id)
        if s is None:
            return
        s.set_text(text)
        if content_is_empty is not None:
            s.content_is_empty = content_is_empty
        self.emit("content", id, s.revision)

    def splice_content(self, id: str, off: int, del_c: int, ins: str) -> None:
        s = self.slots.get(id)
        if s is None:
            return
        s.splice(off, del_c, ins)
        self.emit("content", id, s.revision)

    def append_content(self, id: str, suffix: str) -> None:
        s = self.slots.get(id)
        if s is None:
            return
        s.append(suffix)
        self.emit("content", id, s.revision)

    def set_name(self, id: str, name: str, has_name_line: bool = True) -> None:
        s = self.slots.get(id)
        if s is None:
            return
        s.name = name
        s.has_name_line = has_name_line
        s.revision += 1
        self.emit("name", id, s.revision)

    def set_order(self, ids: list[str]) -> None:
        self.order = list(ids)
        self.emit("reordered", "", 0)

    def revision_map(self) -> dict[str, int]:
        return {id: s.revision for id, s in self.slots.items()}
