"""Message-first chat history model and backend adapter.

v88 makes the structured chat history the authority.  The ChatML text used by
older code is now a serializer/view over ``Message`` objects; block, explorer,
and source panels can still talk to a backend-like API for compatibility.
"""

from __future__ import annotations

from dataclasses import dataclass, field
import hashlib
import json
from typing import Any, Iterable, Optional

from .chatml_parser import END, START, parse as chatml_parse
from .message_buffer import MessageBuffer
from .scanner import FencedBlock


@dataclass
class EditResult:
    """Result compatible with the legacy text backends."""

    start: int
    end: int
    inserted: str
    removed: str
    delta: int
    ok: bool = True
    message_id: str | None = None

    def __getitem__(self, key: str) -> Any:
        return getattr(self, key)


@dataclass(init=False)
class Message:
    """One LLM-chat message backed by a :class:`MessageBuffer`.

    ``Message.content`` remains a string-compatible property for the existing
    GUI, provider, and JSON APIs.  Hot edit paths use ``content_len``,
    ``content_slice`` and ``splice_content`` so they do not rebuild the whole
    body on every keystroke or streamed token.
    """

    id: str
    role: str
    blocks: list[dict[str, Any]]
    metadata: dict[str, Any]
    trailing: str
    _buffer: MessageBuffer

    def __init__(
        self,
        id: str,
        role: str,
        content: str = "",
        blocks: list[dict[str, Any]] | None = None,
        metadata: dict[str, Any] | None = None,
        trailing: str = "",
    ) -> None:
        self.id = str(id)
        self.role = str(role or "user")
        self._buffer = MessageBuffer(content or "")
        self.blocks = list(blocks or [])
        self.metadata = dict(metadata or {})
        self.trailing = trailing or ""

    @property
    def content(self) -> str:
        """Materialize the body for compatibility with legacy callers."""
        return self._buffer.to_string()

    @content.setter
    def content(self, value: str) -> None:
        self._buffer = MessageBuffer(value or "")

    @property
    def content_len(self) -> int:
        return self._buffer.length

    def content_str(self) -> str:
        return self._buffer.to_string()

    def content_slice(self, start: int, end: int) -> str:
        return self._buffer.slice(start, end)

    def splice_content(self, start: int, delete_count: int, inserted: str) -> None:
        self._buffer.splice(start, delete_count, inserted)

    def body_digest(self) -> str:
        return hashlib.blake2b(self.content_str().encode("utf-8")).hexdigest()

    def to_json_obj(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "role": self.role,
            "content": self.content_str(),
            "metadata": dict(self.metadata),
        }

    @classmethod
    def from_json_obj(cls, payload: dict[str, Any], fallback_id: str) -> "Message":
        return cls(
            id=str(payload.get("id") or fallback_id),
            role=str(payload.get("role") or "user"),
            content=str(payload.get("content") or ""),
            metadata=dict(payload.get("metadata") or {}),
        )


@dataclass
class _MessageRange:
    message_id: str
    body_start: int
    body_end: int


@dataclass
class _BlockRange:
    block_id: str
    message_id: str
    rel_body_start: int
    rel_body_end: int


class ChatDocument:
    """Mutable ``Message[]`` authority with lazy ChatML/tree projections.

    Fast paths mutate a single message body directly and invalidate projections.
    Expensive parsing is delayed until a visible panel asks for ``tree()`` or
    ``scan()``.  This is the core optimization from the v60 plan: closed panels
    no longer force per-keystroke reconciliation.
    """

    def __init__(self, messages: Iterable[Message] | None = None):
        self.messages: list[Message] = list(messages or [])
        self.revision: int = 0
        self.prologue: str = ""
        self._chatml_cache: str | None = None
        self._chatml_cache_revision = -1
        self._tree_cache: dict[str, Any] | None = None
        self._tree_cache_revision = -1
        self._previous_tree: dict[str, Any] | None = None
        self._raw_text: str | None = None
        self._id_counter = 1
        self._message_ranges: dict[str, _MessageRange] = {}
        self._block_ranges: dict[str, _BlockRange] = {}
        self.stats: dict[str, int] = {
            "message_edits": 0,
            "chatml_edits": 0,
            "tree_parses": 0,
            "serializes": 0,
        }
        self._ensure_unique_message_ids()

    # ── construction / serialization ───────────────────────────────────

    @classmethod
    def from_chatml(cls, text: str) -> "ChatDocument":
        doc = cls()
        doc.load_chatml(text)
        return doc

    def load_chatml(self, text: str) -> None:
        """Load a fresh source document and reset parse/ID state.

        ``reset_chatml`` is also used for structural edits and intentionally
        reuses the previous tree.  A file open/backend reset is different: it
        must not carry IDs from the old document into the new one.
        """
        self._previous_tree = None
        self._id_counter = 1
        self._message_ranges.clear()
        self._block_ranges.clear()
        self.reset_chatml(text)

    @classmethod
    def from_json(cls, text: str) -> "ChatDocument":
        payload = json.loads(text)
        messages = payload.get("messages", payload if isinstance(payload, list) else [])
        doc = cls(
            Message.from_json_obj(item, f"m:json:{index}")
            for index, item in enumerate(messages)
            if isinstance(item, dict)
        )
        doc._raw_text = None
        doc._invalidate()
        return doc

    def reset_chatml(self, text: str) -> None:
        """Replace the document by parsing a ChatML view.

        If the text contains no parseable messages, keep it as a raw source
        fallback so the source editor never destroys invalid/in-progress input.
        As soon as valid messages appear again, the model returns to structured
        mode.
        """
        tree = chatml_parse(text, self._previous_tree)
        parsed_messages = tree.get("messages", [])
        if not parsed_messages and text:
            self.messages = []
            self._raw_text = text
            self._previous_tree = tree
            self.revision += 1
            self._invalidate(keep_raw=True)
            return

        self._raw_text = None
        self.messages = []
        # Anything before the first opener is a document prologue.
        self.prologue = text[:int(parsed_messages[0].get("openStart", 0))] if parsed_messages else ""
        for index, msg in enumerate(parsed_messages):
            body = text[int(msg.get("bodyStart", 0)):int(msg.get("bodyEnd", 0))]
            msg_id = str(msg.get("id") or self._new_message_id(str(msg.get("role") or "user")))
            # Everything between this message's end and the next one's start.
            gap_start = int(msg.get("closeEnd", 0)) if msg.get("closed") else int(msg.get("bodyEnd", 0))
            gap_end = (
                int(parsed_messages[index + 1].get("openStart", 0))
                if index + 1 < len(parsed_messages) else len(text)
            )
            self.messages.append(Message(
                id=msg_id,
                role=str(msg.get("role") or "user"),
                content=body,
                trailing=text[gap_start:gap_end] if gap_end > gap_start else "",
            ))
        self._ensure_unique_message_ids()
        # Keep absolute message/block ranges warm after every load, just like
        # the Rust message backend.  An absolute source edit can therefore go
        # straight to MessageBuffer without first serializing or reparsing.
        self._overlay_message_ids(tree)
        self._previous_tree = tree
        self.revision += 1
        self._invalidate()
        self._rebuild_block_ranges(tree)

    def to_chatml(self) -> str:
        if self._raw_text is not None:
            return self._raw_text
        if self._chatml_cache is not None and self._chatml_cache_revision == self.revision:
            return self._chatml_cache
        parts: list[str] = []
        ranges: dict[str, _MessageRange] = {}
        pos = 0
        if self.prologue:
            parts.append(self.prologue)
            pos += len(self.prologue)
        for message in self.messages:
            role = (message.role or "user").strip() or "user"
            opener = f"{START}{role}\n"
            parts.append(opener)
            pos += len(opener)
            body_start = pos
            # Materialization is confined to explicit view serialization.  The
            # message edit/streaming hot path mutates MessageBuffer directly.
            body = message.content_str()
            parts.append(body)
            pos += len(body)
            if body and not body.endswith(("\n", "\r")):
                # Separator needed so the END marker remains on its own line.
                # The synthetic separator is part of the ChatML view, not the
                # Message.content authority, so direct-edit fast paths only
                # use the authoritative content span below.
                parts.append("\n")
                pos += 1
            body_end = body_start + len(body)
            ranges[message.id] = _MessageRange(message.id, body_start, body_end)
            closer = f"{END}\n"
            parts.append(closer)
            pos += len(closer)
            if message.trailing:
                parts.append(message.trailing)
                pos += len(message.trailing)
        self._message_ranges = ranges
        self._chatml_cache = "".join(parts)
        self._chatml_cache_revision = self.revision
        self.stats["serializes"] += 1
        return self._chatml_cache

    def to_json(self, *, indent: int | str | None = "\t") -> str:
        payload = {"version": 1, "messages": [message.to_json_obj() for message in self.messages]}
        return json.dumps(payload, ensure_ascii=False, indent=indent)

    # ── parsed views ────────────────────────────────────────────────────

    def tree(self, *, force: bool = False) -> dict[str, Any]:
        """Return the ChatML parse tree for the current message list.

        The parse result is cached by document revision.  Message IDs are
        overwritten from ``Message.id`` so role changes and reorders do not
        re-key GUI cards, file attachments, or projection state.
        """
        if not force and self._tree_cache is not None and self._tree_cache_revision == self.revision:
            return self._tree_cache
        text = self.to_chatml()
        tree = chatml_parse(text, self._previous_tree)
        self.stats["tree_parses"] += 1
        if self._raw_text is None:
            self._overlay_message_ids(tree)
            self._attach_blocks_to_messages(tree)
        self._previous_tree = tree
        self._tree_cache = tree
        self._tree_cache_revision = self.revision
        self._rebuild_block_ranges(tree)
        return tree

    def scan_blocks(self) -> list[FencedBlock]:
        """Backend-compatible fenced block scan using the parsed ChatML view."""
        tree = self.tree()
        text = self.to_chatml()
        blocks: list[FencedBlock] = []
        for index, block in enumerate(tree.get("blocks", [])):
            open_start = int(block.get("openStart", 0))
            name = str(block.get("name") or "Unnamed block")
            unnamed = bool(block.get("unnamed", True))
            name_start: int | None = None
            name_end: int | None = None
            if not unnamed and open_start > 0:
                line_start = text.rfind("\n", 0, max(0, open_start - 1)) + 1
                raw_line = text[line_start:open_start].rstrip("\r\n")
                leading = len(raw_line) - len(raw_line.lstrip())
                stripped = raw_line.strip()
                if stripped:
                    name_start = line_start + leading
                    name_end = name_start + len(stripped)
            blocks.append(FencedBlock(
                id=str(block.get("id") or f"block:{index}"),
                open_start=open_start,
                open_end=int(block.get("openEnd", open_start)),
                body_start=int(block.get("bodyStart", open_start)),
                body_end=int(block.get("bodyEnd", open_start)),
                close_start=int(block.get("closeStart", block.get("bodyEnd", open_start))),
                close_end=int(block.get("closeEnd", block.get("bodyEnd", open_start))),
                fence_length=int(block.get("length", 3)),
                name=name,
                name_start=name_start,
                name_end=name_end,
                unnamed=unnamed,
                mapping_valid=True,
                _index=index,
            ))
        return blocks

    # ── message-first mutations ────────────────────────────────────────

    def edit_message_content(self, message_id: str, start: int, end: int, inserted: str) -> EditResult:
        message = self.message(message_id)
        length = message.content_len
        s = max(0, min(int(start), length))
        e = max(s, min(int(end), length))
        # MessageBuffer.slice only materializes the edited range, not the full
        # message.  Insertion and streaming therefore avoid O(message length)
        # string concatenation.
        removed = message.content_slice(s, e)
        if s == e and not inserted:
            return EditResult(s, e, inserted, removed, 0, True, message_id)
        message.splice_content(s, e - s, inserted)
        delta = len(inserted) - (e - s)
        self._shift_block_ranges_for_message_edit(message_id, s, e, delta)
        self._shift_message_ranges_for_edit(message_id, s, e, delta)
        self.revision += 1
        self.stats["message_edits"] += 1
        self._invalidate_tree_and_chatml()
        return EditResult(s, e, inserted, removed, delta, True, message_id)

    def set_message_content(self, message_id: str, content: str) -> EditResult:
        message = self.message(message_id)
        return self.edit_message_content(message_id, 0, message.content_len, content)

    def edit_block_body(self, block_id: str, start: int, end: int, inserted: str) -> EditResult:
        """Edit a fenced block body by block id without reparsing per key.

        The block-to-message range is learned from the most recent tree render.
        If it is missing (e.g. operation from a cold backend), one parse is done
        to rebuild it; subsequent keystrokes reuse and shift the cached range.
        """
        info = self._block_ranges.get(block_id)
        if info is None:
            self.tree()
            info = self._block_ranges.get(block_id)
        if info is None:
            raise KeyError(f"unknown block id {block_id!r}")
        block_len = max(0, info.rel_body_end - info.rel_body_start)
        s = max(0, min(int(start), block_len))
        e = max(s, min(int(end), block_len))
        result = self.edit_message_content(
            info.message_id,
            info.rel_body_start + s,
            info.rel_body_start + e,
            inserted,
        )
        # edit_message_content shifts the whole block range; keep this block's
        # body start fixed and apply the delta to its body end.
        current = self._block_ranges.get(block_id)
        if current is not None:
            self._block_ranges[block_id] = _BlockRange(
                block_id=current.block_id,
                message_id=current.message_id,
                rel_body_start=info.rel_body_start,
                rel_body_end=info.rel_body_end + result.delta,
            )
        return EditResult(s, e, inserted, result.removed, result.delta, True, info.message_id)

    def set_message_role(self, message_id: str, role: str) -> None:
        self.message(message_id).role = (role or "user").strip() or "user"
        self.revision += 1
        self._invalidate_structure()

    def move_message(self, message_id: str, direction: int) -> bool:
        index = self.message_index(message_id)
        other = index + int(direction)
        if other < 0 or other >= len(self.messages):
            return False
        self.messages[index], self.messages[other] = self.messages[other], self.messages[index]
        self.revision += 1
        self._invalidate_structure()
        return True

    def delete_message(self, message_id: str) -> bool:
        index = self.message_index(message_id)
        del self.messages[index]
        self.revision += 1
        self._invalidate_structure()
        return True

    def append_message(self, role: str, content: str = "") -> Message:
        message = Message(self._new_message_id(role), (role or "user").strip() or "user", content)
        self.messages.append(message)
        self.revision += 1
        self._invalidate_structure()
        return message

    def append_to_message(self, message_id: str, text: str) -> EditResult:
        message = self.message(message_id)
        return self.edit_message_content(message_id, message.content_len, message.content_len, text)

    # ── ChatML-view mutations (source panel / legacy adapters) ──────────

    def apply_chatml_edit(self, start: int, end: int, inserted: str) -> EditResult:
        """Apply a source-coordinate edit, preferring the message hot path.

        ``_message_ranges`` is maintained across body edits, so normal typing
        and LLM streaming can skip both full serialization and ChatML parsing.
        Only edits outside a body (markers, prologue, trailing text, or a
        boundary-crossing range) rebuild the structured document.
        """
        raw_start = max(0, int(start))
        raw_end = max(raw_start, int(end))
        if self._raw_text is None and self.messages:
            message_hit = self._message_for_text_range(raw_start, raw_end)
            if message_hit is not None:
                message, body_start = message_hit
                return self.edit_message_content(
                    message.id,
                    raw_start - body_start,
                    raw_end - body_start,
                    inserted,
                )

        # Structural edits need the materialized view to calculate the removed
        # text and to rebuild the message list correctly.
        old = self.to_chatml()
        length = len(old)
        s = max(0, min(raw_start, length))
        e = max(s, min(raw_end, length))
        removed = old[s:e]
        if s == e and not inserted:
            return EditResult(s, e, inserted, removed, 0)
        new = old[:s] + inserted + old[e:]
        self.reset_chatml(new)
        self.stats["chatml_edits"] += 1
        return EditResult(s, e, inserted, removed, len(inserted) - (e - s))

    # ── lookup helpers ─────────────────────────────────────────────────

    def message(self, message_id: str) -> Message:
        for message in self.messages:
            if message.id == message_id:
                return message
        raise KeyError(f"unknown message id {message_id!r}")

    def message_index(self, message_id: str) -> int:
        for index, message in enumerate(self.messages):
            if message.id == message_id:
                return index
        raise KeyError(f"unknown message id {message_id!r}")

    def _message_for_text_range(self, start: int, end: int) -> tuple[Message, int] | None:
        if self._raw_text is not None or not self.messages:
            return None
        if not self._message_ranges:
            # Serializing is cheaper than parsing and records body spans.
            self.to_chatml()
        by_id = {message.id: message for message in self.messages}
        for message_id, span in self._message_ranges.items():
            if start >= span.body_start and end <= span.body_end and message_id in by_id:
                return by_id[message_id], span.body_start
        # Cold or structurally stale ranges: one parse rebuilds them.
        tree = self.tree()
        for index, record in enumerate(tree.get("messages", [])):
            if index >= len(self.messages):
                break
            body_start = int(record.get("bodyStart", -1))
            body_end = int(record.get("bodyEnd", -1))
            if start >= body_start and end <= body_end:
                return self.messages[index], body_start
        return None

    # ── cache internals ────────────────────────────────────────────────

    def _invalidate(self, *, keep_raw: bool = False) -> None:
        if not keep_raw and self._raw_text is not None and self.messages:
            self._raw_text = None
        self._chatml_cache = None
        self._chatml_cache_revision = -1
        self._tree_cache = None
        self._tree_cache_revision = -1
        self._message_ranges.clear()
        self._block_ranges.clear()

    def _invalidate_tree_and_chatml(self) -> None:
        self._chatml_cache = None
        self._chatml_cache_revision = -1
        self._tree_cache = None
        self._tree_cache_revision = -1

    def _invalidate_structure(self) -> None:
        """Invalidate views and absolute ranges after a structural mutation."""
        self._invalidate_tree_and_chatml()
        self._message_ranges.clear()
        self._block_ranges.clear()

    def _overlay_message_ids(self, tree: dict[str, Any]) -> None:
        parsed_messages = tree.get("messages", [])
        old_to_new: dict[str, str] = {}
        for index, parsed in enumerate(parsed_messages):
            if index >= len(self.messages):
                break
            old_id = str(parsed.get("id", ""))
            new_id = self.messages[index].id
            old_to_new[old_id] = new_id
            parsed["id"] = new_id
            parsed["role"] = self.messages[index].role
            parsed["bodyDigest"] = self.messages[index].body_digest()
        for block in tree.get("blocks", []):
            old_message_id = str(block.get("messageId", ""))
            if old_message_id in old_to_new:
                block["messageId"] = old_to_new[old_message_id]
            # Re-key block ids from the source message id and per-message index.
            block["id"] = f"{block.get('messageId')}:b:{block.get('index', 0)}"
        for collection_name in ("images", "audios", "files"):
            for item in tree.get(collection_name, []):
                old_message_id = str(item.get("messageId", ""))
                if old_message_id in old_to_new:
                    item["messageId"] = old_to_new[old_message_id]

    def _attach_blocks_to_messages(self, tree: dict[str, Any]) -> None:
        by_message: dict[str, list[dict[str, Any]]] = {message.id: [] for message in self.messages}
        for block in tree.get("blocks", []):
            by_message.setdefault(str(block.get("messageId", "")), []).append(block)
        for message in self.messages:
            message.blocks = list(by_message.get(message.id, []))

    def _rebuild_block_ranges(self, tree: dict[str, Any]) -> None:
        self._block_ranges.clear()
        message_body_starts = {
            str(message.get("id")): int(message.get("bodyStart", 0))
            for message in tree.get("messages", [])
        }
        self._message_ranges = {
            str(message.get("id")): _MessageRange(
                str(message.get("id")),
                int(message.get("bodyStart", 0)),
                int(message.get("bodyEnd", 0)),
            )
            for message in tree.get("messages", [])
        }
        for block in tree.get("blocks", []):
            message_id = str(block.get("messageId", ""))
            body_start = message_body_starts.get(message_id)
            if body_start is None:
                continue
            self._block_ranges[str(block.get("id"))] = _BlockRange(
                block_id=str(block.get("id")),
                message_id=message_id,
                rel_body_start=int(block.get("bodyStart", 0)) - body_start,
                rel_body_end=int(block.get("bodyEnd", 0)) - body_start,
            )

    def _shift_block_ranges_for_message_edit(self, message_id: str, start: int, end: int, delta: int) -> None:
        if not self._block_ranges or delta == 0:
            return
        updated: dict[str, _BlockRange] = {}
        for block_id, info in self._block_ranges.items():
            if info.message_id != message_id:
                updated[block_id] = info
                continue
            rel_start = info.rel_body_start
            rel_end = info.rel_body_end
            if end <= rel_start:
                rel_start += delta
                rel_end += delta
            elif start >= rel_end:
                pass
            else:
                rel_end = max(rel_start, rel_end + delta)
            updated[block_id] = _BlockRange(block_id, message_id, rel_start, rel_end)
        self._block_ranges = updated

    def _shift_message_ranges_for_edit(self, message_id: str, start: int, end: int, delta: int) -> None:
        if not self._message_ranges:
            return
        edited = self._message_ranges.get(message_id)
        if edited is None:
            return
        old_body_end = edited.body_end
        updated: dict[str, _MessageRange] = {}
        for mid, span in self._message_ranges.items():
            if mid == message_id:
                updated[mid] = _MessageRange(mid, span.body_start, max(span.body_start, span.body_end + delta))
            elif span.body_start >= old_body_end:
                updated[mid] = _MessageRange(mid, span.body_start + delta, span.body_end + delta)
            else:
                updated[mid] = span
        self._message_ranges = updated

    def _ensure_unique_message_ids(self) -> None:
        used: set[str] = set()
        for message in self.messages:
            if not message.id or message.id in used:
                message.id = self._new_message_id(message.role, used)
            used.add(message.id)

    def _new_message_id(self, role: str, used: set[str] | None = None) -> str:
        used = used or {message.id for message in self.messages}
        safe_role = (role or "user").strip() or "user"
        while True:
            candidate = f"m:{safe_role}:{self._id_counter}"
            self._id_counter += 1
            if candidate not in used:
                return candidate


class MessageBackend:
    """Backend adapter exposing the legacy text-backend protocol.

    GUI code and projection/explorer engines can continue calling ``text()``,
    ``scan()``, and ``apply_edit()`` while the underlying authority is a
    ``ChatDocument`` message list.
    """

    def __init__(self, document: ChatDocument | None = None):
        self.name = "MessageStore (Message[] authority)"
        self.document = document or ChatDocument()
        self.stats: dict[str, int] = {"applied": 0, "dropped": 0, "ops": 0, "coalesced": 0}

    @property
    def revision(self) -> int:
        return self.document.revision

    @property
    def messages(self) -> list[Message]:
        return self.document.messages

    def reset(self, text: str) -> None:
        self.document.load_chatml(text)

    def text(self) -> str:
        return self.document.to_chatml()

    def tree(self, *, force: bool = False) -> dict[str, Any]:
        return self.document.tree(force=force)

    def scan(self) -> list[FencedBlock]:
        return self.document.scan_blocks()

    def apply_edit(self, edit: dict[str, Any]) -> EditResult:
        result = self.document.apply_chatml_edit(
            int(edit.get("start", 0)),
            int(edit.get("end", edit.get("start", 0))),
            str(edit.get("inserted", "")),
        )
        self.stats["applied"] += 1
        self.stats["ops"] += 1
        return result

    def edit_message_content(self, message_id: str, start: int, end: int, inserted: str) -> EditResult:
        result = self.document.edit_message_content(message_id, start, end, inserted)
        self.stats["applied"] += 1
        self.stats["ops"] += 1
        return result

    def edit_block_body(self, block_id: str, start: int, end: int, inserted: str) -> EditResult:
        result = self.document.edit_block_body(block_id, start, end, inserted)
        self.stats["applied"] += 1
        self.stats["ops"] += 1
        return result

    def set_message_role(self, message_id: str, role: str) -> None:
        self.document.set_message_role(message_id, role)
        self.stats["ops"] += 1

    def move_message(self, message_id: str, direction: int) -> bool:
        moved = self.document.move_message(message_id, direction)
        if moved:
            self.stats["ops"] += 1
        return moved

    def delete_message(self, message_id: str) -> bool:
        deleted = self.document.delete_message(message_id)
        if deleted:
            self.stats["ops"] += 1
        return deleted

    def to_json(self, *, indent: int | str | None = "\t") -> str:
        return self.document.to_json(indent=indent)
