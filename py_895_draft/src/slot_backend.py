from __future__ import annotations
from dataclasses import dataclass, field
from typing import Callable, Any, Optional

from .slot_model import SlotModel, Slot, ModelEvent
from .sync_pump import SyncPump, PumpOp
from .scanner import scan_structure, assign_stable_ids, FencedBlock


@dataclass
class LayoutSeg:
    slot_id: str
    kind: str
    start: int
    end: int


@dataclass
class Layout:
    text: str
    segs: list[LayoutSeg]


def parse_document(text: str) -> list[dict[str, Any]]:
    lines = text.split("\n")
    items = []
    prose = []
    def flush_prose() -> None:
        if prose:
            items.append({
                "kind": "prose",
                "name": "",
                "hasNameLine": False,
                "content": "\n".join(prose),
                "contentIsEmpty": len(prose) == 0,
                "openLine": "",
                "closed": True,
                "closeLine": ""
            })
            prose.clear()

    i = 0
    fence_re = lambda line: line.lstrip().startswith("```")
    while i < len(lines):
        line = lines[i]
        if fence_re(line):
            name = ""
            has_name_line = False
            if prose and prose[-1].strip() != "":
                name = prose.pop()
                has_name_line = True
            open_line = line
            i += 1
            inner = []
            closed = False
            close_line = "```"
            while i < len(lines):
                if fence_re(lines[i]):
                    closed = True
                    close_line = lines[i]
                    i += 1
                    break
                inner.append(lines[i])
                i += 1
            flush_prose()
            items.append({
                "kind": "block",
                "name": name,
                "hasNameLine": has_name_line,
                "content": "\n".join(inner),
                "contentIsEmpty": len(inner) == 0,
                "openLine": open_line,
                "closed": closed,
                "closeLine": close_line
            })
        else:
            prose.append(line)
            i += 1
    flush_prose()
    return items


def serialize_one(s: Slot) -> str:
    if s.kind == "prose":
        return s.text
    out = ""
    if s.has_name_line:
        out += s.name + "\n"
    out += s.open_line
    if not s.content_is_empty:
        out += "\n" + s.text
    if s.closed:
        out += "\n" + s.close_line
    return out


def serialize_slots(ordered: list[Slot]) -> str:
    return "\n".join(serialize_one(s) for s in ordered)


def build_layout(ordered: list[Slot]) -> Layout:
    segs = []
    p = 0
    for idx, s in enumerate(ordered):
        if idx > 0:
            p += 1
        if s.kind == "prose":
            segs.append(LayoutSeg(slot_id=s.id, kind="prose", start=p, end=p + len(s.text)))
            p += len(s.text)
        else:
            if s.has_name_line:
                segs.append(LayoutSeg(slot_id=s.id, kind="name", start=p, end=p + len(s.name)))
                p += len(s.name) + 1
            segs.append(LayoutSeg(slot_id=s.id, kind="fenceOpen", start=p, end=p + len(s.open_line)))
            p += len(s.open_line)
            if not s.content_is_empty:
                p += 1
                segs.append(LayoutSeg(slot_id=s.id, kind="content", start=p, end=p + len(s.text)))
                p += len(s.text)
            if s.closed:
                p += 1
                segs.append(LayoutSeg(slot_id=s.id, kind="fenceClose", start=p, end=p + len(s.close_line)))
                p += len(s.close_line)
    return Layout(text=serialize_slots(ordered), segs=segs)


def same_order(a: list[str], b: list[str]) -> bool:
    if len(a) != len(b):
        return False
    for i in range(len(a)):
        if a[i] != b[i]:
            return False
    return True


def plan_reconcile(items: list[dict[str, Any]], model: SlotModel) -> dict[str, Any]:
    existing = model.ordered()
    used = set()
    order = []
    updates = []
    creates = []
    new_prefix = "__new__"

    for item in items:
        match = None
        for s in existing:
            if s.id in used:
                continue
            if s.kind != item["kind"]:
                continue
            if item["kind"] == "prose" or (s.name == item["name"] and s.has_name_line == item["hasNameLine"]):
                match = s
                break
        if not match:
            for s in existing:
                if s.id in used:
                    continue
                if s.kind == item["kind"]:
                    match = s
                    break

        if match:
            used.add(match.id)
            order.append(match.id)
            u = {"id": match.id}
            if match.text != item["content"]:
                u["content"] = item["content"]
                u["contentIsEmpty"] = item["contentIsEmpty"]
            elif match.content_is_empty != item["contentIsEmpty"]:
                u["contentIsEmpty"] = item["contentIsEmpty"]
            if item["kind"] == "block":
                if match.name != item["name"] or match.has_name_line != item["hasNameLine"]:
                    u["name"] = item["name"]
                    u["hasNameLine"] = item["hasNameLine"]
                if match.open_line != item["openLine"]:
                    u["openLine"] = item["openLine"]
                if match.closed != item["closed"]:
                    u["closed"] = item["closed"]
                if match.close_line != item["closeLine"]:
                    u["closeLine"] = item["closeLine"]
            if len(u) > 1:
                updates.append(u)
        else:
            idx = len(creates)
            order.append(f"{new_prefix}{idx}")
            creates.append({"spec": item})

    removes = [s.id for s in existing if s.id not in used]
    return {"creates": creates, "updates": updates, "removes": removes, "order": order}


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
        def _do_reset(model: SlotModel) -> None:
            for id in list(model.order):
                model.remove_slot(id)
            for spec in parse_document(text):
                model.create_slot(spec)
        self.model.transaction(_do_reset)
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
        blocks = []
        for i, s in enumerate(ordered):
            if s.kind != "block":
                continue
            c = next((seg for seg in segs if seg.slot_id == s.id and seg.kind == "content"), None)
            fo = next((seg for seg in segs if seg.slot_id == s.id and seg.kind == "fenceOpen"), None)
            # ``content`` begins immediately after the opening-fence newline
            # whenever a body segment exists, including a whitespace-only or
            # zero-width blank-line body.  An empty closed block has a newline
            # before its close fence; an empty unclosed fence at EOF does not.
            # Using the fence segment directly also fixes unnamed blocks, whose
            # open position cannot be derived by subtracting a name length.
            body_start = c.start if c else (fo.end + (1 if s.closed else 0) if fo else 0)
            body_len = len(s.text)
            open_start = fo.start if fo else body_start
            blocks.append(FencedBlock(
                id=s.id,
                name=s.name or "Unnamed block",
                unnamed=not s.name,
                body_start=body_start,
                body_end=body_start + body_len,
                open_start=open_start,
                mapping_valid=True,
                _index=i
            ))
        return blocks

    def on_structure(self, cb: Callable[..., None]) -> None:
        self.structure_cb = cb
        self._ensure_listener()

    def apply_edit(self, edit: dict[str, Any]) -> dict[str, Any]:
        start = edit["start"]
        end = edit.get("end", 0)
        inserted = edit.get("inserted", "")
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
            cur = self.text()
            new_text = cur[:start] + inserted + cur[end:]
            self.reconcile(new_text)
            return {
                "start": start, "end": end, "inserted": inserted,
                "removed": cur[start:end], "delta": len(inserted) - (end - start), "ok": True
            }

        local = self._map_flat_to_slot(layout, start, end)
        if not local:
            cur = self.text()
            new_text = cur[:start] + inserted + cur[end:]
            self.reconcile(new_text)
            return {
                "start": start, "end": end, "inserted": inserted,
                "removed": cur[start:end], "delta": len(inserted) - (end - start), "ok": True
            }
        slot_id, map_start, map_del = local["slot_id"], local["start"], local["del_len"]

        if not self.pump.can_offer(len(inserted) + 16):
            self.stats["dropped"] += 1
            ok = False
        else:
            self.pump.offer(PumpOp.Splice(slot_id=slot_id, start=map_start, delete_count=map_del, insert=inserted))
            ok = True

        self.pump.drain()
        self.stats["applied"] = self.pump.stats["applied"]
        self.stats["dropped"] = self.pump.stats["dropped"]
        self.stats["coalesced"] = self.pump.stats["coalesced_away"]

        return {
            "start": start, "end": end, "inserted": inserted, "removed": "",
            "delta": len(inserted) - (end - start), "ok": ok
        }

    def _map_flat_to_slot(self, layout: Layout, start: int, end: int) -> Optional[dict[str, Any]]:
        segs = layout.segs
        def find_seg(pos: int) -> Optional[LayoutSeg]:
            for s in segs:
                if pos >= s.start and pos <= s.end:
                    return s
            if segs and pos > segs[-1].end:
                return segs[-1]
            return None

        a = find_seg(start)
        b = find_seg(start if end == start else max(start, end - 1))
        if not a or not b or a.slot_id != b.slot_id:
            return None
        slot = self.model.get(a.slot_id)
        if not slot:
            return None
        local_start = start - a.start
        del_len = min(end - start, len(slot.text) - local_start)
        return {
            "slot_id": a.slot_id,
            "start": max(0, local_start),
            "del_len": max(0, del_len),
            "single": True
        }

    def reconcile(self, source_text: str) -> None:
        items = parse_document(source_text)
        plan = plan_reconcile(items, self.model)
        def _apply(model: SlotModel) -> None:
            for u in plan["updates"]:
                self._apply_update(model, u)
            created_ids = []
            for c in plan["creates"]:
                created_ids.append(model.create_slot(c["spec"]))
            for id in plan["removes"]:
                model.remove_slot(id)
            # plan_reconcile uses __new__ placeholders while planning. Resolve
            # them to the actual SlotModel IDs before publishing order.
            resolved_order = []
            for id in plan["order"]:
                if isinstance(id, str) and id.startswith("__new__"):
                    resolved_order.append(created_ids[int(id[len("__new__"):])])
                else:
                    resolved_order.append(id)
            if not same_order(model.order, resolved_order):
                model.set_order(resolved_order)
        self.model.transaction(_apply)
        self._cached_rev = -1
        if self.structure_cb:
            self.structure_cb(self.scan())

    def _apply_update(self, model: SlotModel, u: dict[str, Any]) -> None:
        s = model.get(u["id"])
        if not s:
            return
        if "content" in u:
            model.set_content(u["id"], u["content"], u.get("contentIsEmpty"))
        elif "contentIsEmpty" in u:
            s.content_is_empty = u["contentIsEmpty"]
        if "name" in u:
            model.set_name(u["id"], u["name"], u.get("hasNameLine", True))
        if "openLine" in u:
            s.open_line = u["openLine"]
        if "closed" in u:
            s.closed = u["closed"]
        if "closeLine" in u:
            s.close_line = u["closeLine"]
