"""Explorer attach engine: cycle files between full / signature / none.

Tk-free core of the explorer view.  All document mutations flow through
``backend.apply_edit`` (single text authority).  An attachment is identified
by ``(message_id, display_path)`` — the path line above the fence doubles as
the parser block name, so the link survives any reparse.  When a file is
cycled to ``none`` its chunk is removed from the document but the attachment
record keeps a *message-relative* anchor and the last full text, so cycling
back re-inserts at the same spot byte-exactly.
"""

from __future__ import annotations

import json
import os
import threading
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Dict, List, Optional

from .file_blocks import (
    build_chunk,
    chunk_span,
    digest,
    display_path_for,
    file_ext,
    insertion_for,
    is_binary_file,
    lang_for_ext,
    read_file_normalized,
    snap_outside_blocks,
)
from .signature_extractor import extract_signatures, supports_signatures
from .telemetry import log_event

MODE_NONE = "none"
MODE_FULL = "full"
MODE_SIGNATURE = "signature"
MODE_MIXED = "..."

_VALID_MODES = (MODE_NONE, MODE_FULL, MODE_SIGNATURE)


@dataclass
class Attachment:
    path: str                  # display path (root-relative posix, or absolute posix)
    message_id: str
    mode: str = MODE_NONE
    anchor: int = 0            # offset from message bodyStart, used when mode == none
    full_text: str = ""        # last known full body (survives disk deletion)
    disk_digest: str = ""      # digest of file content when last read from disk
    padded: bool = False       # insertion added a blank separator line before the chunk


@dataclass
class OpResult:
    ok: bool
    changed: bool
    mode: str
    message: str = ""


class AttachmentStore:
    """Persisted map of (message_id, path) -> Attachment (atomic JSON writes)."""

    def __init__(self, state_path: str | Path | None = None):
        self.state_path = Path(state_path) if state_path is not None else None
        self._records: Dict[str, Attachment] = {}
        self._lock = threading.Lock()
        self._load()

    @staticmethod
    def _key(path: str, message_id: str) -> str:
        return f"{message_id}|{path}"

    def get(self, path: str, message_id: str) -> Optional[Attachment]:
        with self._lock:
            record = self._records.get(self._key(path, message_id))
            return Attachment(**asdict(record)) if record else None

    def put(self, record: Attachment) -> None:
        with self._lock:
            self._records[self._key(record.path, record.message_id)] = record
            self._schedule_save()

    def delete(self, path: str, message_id: str) -> None:
        with self._lock:
            self._records.pop(self._key(path, message_id), None)
            self._schedule_save()

    # --- debounced save (P2) ---
    _save_timer = None

    def _schedule_save(self):
        if self.state_path is None:
            return
        import threading
        if getattr(self, "_save_timer", None):
            self._save_timer.cancel()
            self._save_timer = None
        self._save()

    def all(self) -> List[Attachment]:
        with self._lock:
            return [Attachment(**asdict(record)) for record in self._records.values()]

    def clear(self) -> None:
        with self._lock:
            self._records.clear()
            self._save()

    def rename_message(self, old_id: str, new_id: str) -> int:
        """Re-key every record of a message whose id changed (e.g. role edit).

        Message ids embed the role, so changing a role produces a new id for
        the same message; the links must follow it.  Returns records moved.
        """
        if old_id == new_id:
            return 0
        with self._lock:
            moved = 0
            for key in [k for k in self._records if k.startswith(old_id + "|")]:
                record = self._records.pop(key)
                record.message_id = new_id
                self._records[self._key(record.path, new_id)] = record
                moved += 1
            if moved:
                self._save()
            return moved

    def _load(self) -> None:
        if self.state_path is None or not self.state_path.exists():
            return
        try:
            raw = json.loads(self.state_path.read_text(encoding="utf-8"))
            for payload in raw.get("records", []):
                record = Attachment(**payload)
                if record.mode in _VALID_MODES:
                    self._records[self._key(record.path, record.message_id)] = record
        except (OSError, json.JSONDecodeError, TypeError):
            self._records = {}

    def _save(self) -> None:
        if self.state_path is None:
            return
        payload = {"version": 1, "records": [asdict(record) for record in self._records.values()]}
        self.state_path.parent.mkdir(parents=True, exist_ok=True)
        try:
            self.state_path.write_text(json.dumps(payload, ensure_ascii=False, indent="\t"), encoding="utf-8")
        except OSError:
            pass


class ExplorerEngine:
    """Attach/detach files as message chunks with a lossless mode cycle."""

    def __init__(
        self,
        backend: Any,
        working_root: str | Path,
        *,
        state_path: str | Path | None = None,
        registry: Any = None,
    ):
        self.backend = backend
        self.working_root = Path(working_root).expanduser().resolve()
        self.store = AttachmentStore(state_path)
        self.registry = registry  # optional FileSystemRegistry for FILES polling

    # ── configuration ────────────────────────────────────────────────────

    def set_working_root(self, working_root: str | Path) -> None:
        self.working_root = Path(working_root).expanduser().resolve()

    # ── queries ──────────────────────────────────────────────────────────

    def display_path(self, abs_path: str | Path) -> str:
        return display_path_for(abs_path, self.working_root)

    def abs_path(self, display: str) -> Path:
        raw = Path(display)
        return raw if raw.is_absolute() else self.working_root / raw

    def mode_for(self, abs_path: str | Path, message_id: Optional[str]) -> str:
        """Current mode of a file for one message ('' when unattached)."""
        if not message_id:
            return ""
        record = self.store.get(self.display_path(abs_path), message_id)
        if record is None or record.mode == MODE_NONE:
            return ""
        return record.mode

    def folder_mode(self, abs_folder: str | Path, message_id: Optional[str]) -> str:
        """Aggregate mode of attached descendants: '', a shared mode, or MIXED."""
        if not message_id:
            return ""
        prefix = self.display_path(abs_folder)
        modes = set()
        for record in self.store.all():
            if record.message_id != message_id or record.mode == MODE_NONE:
                continue
            if record.path == prefix or record.path.startswith(prefix + "/") or record.path.startswith(prefix + "\\"):
                modes.add(record.mode)
                if len(modes) > 1:
                    return MODE_MIXED
        return modes.pop() if modes else ""

    def attachments_for_message(self, message_id: str) -> List[Attachment]:
        return [record for record in self.store.all() if record.message_id == message_id]

    def external_paths(self) -> List[str]:
        """Absolute display paths attached outside the working root."""
        seen: Dict[str, None] = {}
        for record in self.store.all():
            if Path(record.path).is_absolute():
                seen.setdefault(record.path, None)
        return list(seen)

    # ── reconciliation ───────────────────────────────────────────────────

    def reconcile(self, tree: Dict[str, Any]) -> bool:
        """Sync records against the freshly parsed tree.

        A chunk the user hand-deleted (or whose message vanished) downgrades
        its record to ``none`` — the link and last anchor are kept, never
        dropped.  Returns True when any record changed.
        """
        changed = False
        blocks_by_key = {
            (block.get("messageId"), block.get("name")): block
            for block in tree.get("blocks", [])
        }
        message_ids = {message.get("id") for message in tree.get("messages", [])}
        for record in self.store.all():
            if record.mode == MODE_NONE:
                continue
            block = blocks_by_key.get((record.message_id, record.path))
            if block is None or record.message_id not in message_ids:
                record.mode = MODE_NONE
                self.store.put(record)
                self._unbind(record.path)
                changed = True
        return changed

    # ── the cycle ────────────────────────────────────────────────────────

    def next_mode(self, abs_path: str | Path, message_id: str) -> str:
        current = self.mode_for(abs_path, message_id) or MODE_NONE
        signature_ok = supports_signatures(file_ext(abs_path))
        if current == MODE_NONE:
            return MODE_FULL
        if current == MODE_FULL:
            return MODE_SIGNATURE if signature_ok else MODE_NONE
        return MODE_NONE

    def cycle(
        self,
        abs_path: str | Path,
        tree: Dict[str, Any],
        message_id: str,
        insert_at: Optional[int] = None,
    ) -> OpResult:
        return self.set_mode(abs_path, tree, message_id, self.next_mode(abs_path, message_id), insert_at=insert_at)

    def set_mode(
        self,
        abs_path: str | Path,
        tree: Dict[str, Any],
        message_id: str,
        target: str,
        insert_at: Optional[int] = None,
    ) -> OpResult:
        if target not in _VALID_MODES:
            return OpResult(False, False, MODE_NONE, f"unknown mode {target!r}")
        display = self.display_path(abs_path)
        record = self.store.get(display, message_id)
        current = record.mode if record else MODE_NONE
        if current == target:
            return OpResult(True, False, target, "")

        message = next((m for m in tree.get("messages", []) if m.get("id") == message_id), None)
        if message is None:
            return OpResult(False, False, current, "target message not found — click a message first")

        block = self._find_block(tree, message_id, display)
        try:
            if target == MODE_NONE:
                result = self._detach(tree, message, record, block)
            elif current == MODE_NONE:
                result = self._attach(tree, message, display, abs_path, target, record, insert_at)
            else:
                result = self._swap_body(tree, display, abs_path, record, block, target)
        except Exception as exc:  # a failed edit must never corrupt the store
            log_event("explorer_op_failed", path=display, message_id=message_id, error=str(exc))
            return OpResult(False, False, current, f"operation failed: {exc}")
        if result.ok and result.changed:
            log_event("explorer_mode_set", path=display, message_id=message_id, mode=target)
        return result

    def update_attached_body(self, abs_path: str | Path, tree: Dict[str, Any], message_id: str, new_body: str) -> OpResult:
        """Update the body of an attached (full) chunk in place and refresh the
        stored text so later mode swaps / signature extraction see the new
        content. Returns not-ok when the chunk is not attached in full mode.

        Used by the model-settings block editor to keep an included config in
        sync while the user types (the "link" semantics)."""
        display = self.display_path(abs_path)
        record = self.store.get(display, message_id)
        if record is None or record.mode != MODE_FULL:
            return OpResult(False, False, MODE_NONE, "not attached in full mode")
        block = self._find_block(tree, message_id, display)
        if block is None:
            return OpResult(False, False, MODE_NONE, "chunk not found")
        try:
            self.backend.apply_edit({
                "start": int(block["bodyStart"]),
                "end": int(block["bodyEnd"]),
                "inserted": new_body,
            })
        except Exception as exc:
            return OpResult(False, False, record.mode, f"update failed: {exc}")
        record.full_text = new_body
        self.store.put(record)
        return OpResult(True, True, MODE_FULL, f"{display} synced")

    # ── transitions ──────────────────────────────────────────────────────

    def _attach(
        self,
        tree: Dict[str, Any],
        message: Dict[str, Any],
        display: str,
        abs_path: str | Path,
        target: str,
        record: Optional[Attachment],
        insert_at: Optional[int],
    ) -> OpResult:
        content, source = self._load_content(abs_path, record)
        if content is None:
            return OpResult(False, False, MODE_NONE, f"cannot read {display} (missing or binary)")
        ext = file_ext(abs_path)
        if target == MODE_SIGNATURE:
            body = self._signatures_of(content, ext)
        else:
            body = content
        chunk = build_chunk(display, body, lang_for_ext(ext))

        text = self.backend.text()
        body_start = int(message["bodyStart"])
        body_end = int(message["bodyEnd"])
        if insert_at is not None:
            position = insert_at
        elif record is not None:
            position = body_start + min(record.anchor, max(0, body_end - body_start))
        else:
            position = body_end
        position = snap_outside_blocks(position, message, tree.get("blocks", []), text)
        position, inserted, padded = insertion_for(text, position, chunk)
        self.backend.apply_edit({"start": position, "end": position, "inserted": inserted})

        updated = record or Attachment(path=display, message_id=str(message["id"]))
        updated.mode = target
        updated.full_text = content
        if source == "disk":
            updated.disk_digest = digest(content)
        updated.anchor = position - body_start
        updated.padded = padded
        self.store.put(updated)
        self._bind(display, abs_path, content)
        return OpResult(True, True, target, f"{display} → {target}")

    def _detach(
        self,
        tree: Dict[str, Any],
        message: Dict[str, Any],
        record: Optional[Attachment],
        block: Optional[Dict[str, Any]],
    ) -> OpResult:
        if record is None:
            return OpResult(True, False, MODE_NONE, "")
        if block is None:
            # Already gone from the document (hand-deleted); just downgrade.
            record.mode = MODE_NONE
            self.store.put(record)
            self._unbind(record.path)
            return OpResult(True, False, MODE_NONE, "")
        text = self.backend.text()
        if record.mode == MODE_FULL:
            # Preserve any edits made while attached.
            record.full_text = text[int(block["bodyStart"]):int(block["bodyEnd"])]
        self._unbind(record.path)  # resolve the backend block before it is deleted
        span = chunk_span(text, block)
        start = span.start
        if (
            record.padded
            and start >= 2
            and text[start - 1] == "\n"
            and text[start - 2] == "\n"
        ):
            # Remove the separator blank line this attachment's insert added.
            start -= 1
        self.backend.apply_edit({"start": start, "end": span.end, "inserted": ""})
        record.mode = MODE_NONE
        record.anchor = start - int(message["bodyStart"])
        self.store.put(record)
        return OpResult(True, True, MODE_NONE, f"{record.path} → none (link kept)")

    def _swap_body(
        self,
        tree: Dict[str, Any],
        display: str,
        abs_path: str | Path,
        record: Optional[Attachment],
        block: Optional[Dict[str, Any]],
        target: str,
    ) -> OpResult:
        if record is None or block is None:
            # Record says attached but the chunk is gone; recover via attach.
            message = next((m for m in tree.get("messages", []) if m.get("id") == (record.message_id if record else None)), None)
            if message is None:
                return OpResult(False, False, MODE_NONE, "chunk not found")
            return self._attach(tree, message, display, abs_path, target, record, None)
        text = self.backend.text()
        current_body = text[int(block["bodyStart"]):int(block["bodyEnd"])]
        if record.mode == MODE_FULL:
            record.full_text = current_body  # capture edits before folding
        if target == MODE_SIGNATURE:
            new_body = self._signatures_of(record.full_text, file_ext(abs_path))
        else:
            new_body = record.full_text
        self.backend.apply_edit({
            "start": int(block["bodyStart"]),
            "end": int(block["bodyEnd"]),
            "inserted": new_body,
        })
        record.mode = target
        self.store.put(record)
        return OpResult(True, True, target, f"{display} → {target}")

    # ── helpers ──────────────────────────────────────────────────────────

    def _load_content(self, abs_path: str | Path, record: Optional[Attachment]) -> tuple[Optional[str], str]:
        """Prefer cached text (preserves edits across a none cycle), else disk."""
        if record is not None and record.full_text:
            return record.full_text, "cache"
        path = Path(abs_path)
        if not path.is_file() or is_binary_file(path):
            return None, "disk"
        return read_file_normalized(path), "disk"

    @staticmethod
    def _signatures_of(content: str, ext: str) -> str:
        signatures, count = extract_signatures(content, ext)
        if not count:
            return "(no signatures found)"
        # A pathological signature containing a long backtick run could
        # terminate the surrounding fence early; neutralize it.
        return signatures.replace("````", "'''")

    @staticmethod
    def _find_block(tree: Dict[str, Any], message_id: str, display: str) -> Optional[Dict[str, Any]]:
        for block in tree.get("blocks", []):
            if block.get("messageId") == message_id and block.get("name") == display:
                return block
        return None

    def _bind(self, display: str, abs_path: str | Path, content: str) -> None:
        """Register the disk link so FILES polling reports external edits."""
        if self.registry is None:
            return
        try:
            backend_id = self._backend_block_id(display)
            if backend_id:
                self.registry.bind_existing(backend_id, str(abs_path), content)
        except Exception as exc:
            log_event("explorer_bind_failed", path=display, error=str(exc))

    def _unbind(self, display: str) -> None:
        if self.registry is None:
            return
        try:
            backend_id = self._backend_block_id(display)
            if backend_id:
                self.registry.unlink(backend_id)
            elif hasattr(self.registry, "unlink_by_path"):
                # The chunk may already be gone from the document (hand-deleted).
                self.registry.unlink_by_path(str(self.abs_path(display)))
        except Exception:
            pass

    def _backend_block_id(self, display: str) -> Optional[str]:
        for block in self.backend.scan():
            if getattr(block, "name", "") == display:
                return str(getattr(block, "id", "")) or None
        return None
