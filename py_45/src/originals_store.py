"""Durable, out-of-band storage for the full form of projected blocks.

The active document deliberately contains no editor-specific metadata.  This
store is therefore the recovery point used while a block is shown as a
projection such as signatures or statistics.  It can be memory-only or backed
by a small JSON file.
"""

from __future__ import annotations

from dataclasses import asdict, dataclass, field
import json
from pathlib import Path
import threading
import time
from typing import Any


@dataclass
class OriginalEntry:
    """The full, lossless content associated with one live block identity."""

    block_id: str
    full_text: str
    created_at: float = field(default_factory=time.time)
    metadata: dict[str, Any] = field(default_factory=dict)


class OriginalsStore:
    """Map live block identifiers to their original content.

    Passing ``path`` makes the cache survive an application restart.  The
    document itself remains free of hidden markers; callers must only reuse a
    persisted entry after independently verifying that its block identity still
    refers to the expected document block.
    """

    def __init__(self, path: str | Path | None = None):
        self.path = Path(path).expanduser() if path is not None else None
        self._entries: dict[str, OriginalEntry] = {}
        self._lock = threading.RLock()
        if self.path is not None:
            self._load()

    def get(self, block_id: str) -> OriginalEntry | None:
        with self._lock:
            entry = self._entries.get(block_id)
            if entry is None:
                return None
            return OriginalEntry(
                block_id=entry.block_id,
                full_text=entry.full_text,
                created_at=entry.created_at,
                metadata=dict(entry.metadata),
            )

    def has(self, block_id: str) -> bool:
        with self._lock:
            return block_id in self._entries

    def set(
        self,
        block_id: str,
        full_text: str,
        *,
        metadata: dict[str, Any] | None = None,
    ) -> OriginalEntry:
        if not block_id:
            raise ValueError("block_id must not be empty")
        if not isinstance(full_text, str):
            raise TypeError("full_text must be a string")
        with self._lock:
            previous = self._entries.get(block_id)
            entry = OriginalEntry(
                block_id=block_id,
                full_text=full_text,
                created_at=previous.created_at if previous else time.time(),
                metadata=dict(metadata if metadata is not None else (previous.metadata if previous else {})),
            )
            self._entries[block_id] = entry
            self._save()
            return self.get(block_id)  # type: ignore[return-value]

    def delete(self, block_id: str) -> None:
        with self._lock:
            if block_id in self._entries:
                del self._entries[block_id]
                self._save()

    def clear(self) -> None:
        with self._lock:
            if self._entries:
                self._entries.clear()
                self._save()

    def snapshot(self) -> dict[str, OriginalEntry]:
        with self._lock:
            return {
                block_id: OriginalEntry(
                    block_id=entry.block_id,
                    full_text=entry.full_text,
                    created_at=entry.created_at,
                    metadata=dict(entry.metadata),
                )
                for block_id, entry in self._entries.items()
            }

    def _load(self) -> None:
        assert self.path is not None
        try:
            raw = json.loads(self.path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return
        except (OSError, json.JSONDecodeError) as exc:
            raise ValueError(f"cannot read originals store {self.path}") from exc
        if not isinstance(raw, dict) or raw.get("version") != 1:
            raise ValueError(f"unsupported originals store format in {self.path}")
        entries = raw.get("entries", {})
        if not isinstance(entries, dict):
            raise ValueError(f"invalid originals store entries in {self.path}")
        for block_id, payload in entries.items():
            if not isinstance(block_id, str) or not isinstance(payload, dict):
                raise ValueError(f"invalid originals store entry in {self.path}")
            full_text = payload.get("full_text")
            if not isinstance(full_text, str):
                raise ValueError(f"invalid original content in {self.path}")
            metadata = payload.get("metadata", {})
            if not isinstance(metadata, dict):
                metadata = {}
            self._entries[block_id] = OriginalEntry(
                block_id=block_id,
                full_text=full_text,
                created_at=float(payload.get("created_at", time.time())),
                metadata=metadata,
            )

    def _save(self) -> None:
        if self.path is None:
            return
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "version": 1,
            "entries": {block_id: asdict(entry) for block_id, entry in self._entries.items()},
        }
        temporary = self.path.with_name(f".{self.path.name}.tmp")
        temporary.write_text(
            json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")),
            encoding="utf-8",
        )
        temporary.replace(self.path)
