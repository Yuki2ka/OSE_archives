from __future__ import annotations
from dataclasses import dataclass
from typing import Callable, Any

from .piece_table import PieceTable
from .position_shift_index import PositionShiftIndex
from .scanner import scan_structure, assign_stable_ids, FencedBlock


@dataclass
class EditResult:
    start: int
    end: int
    inserted: str
    removed: str
    delta: int
    ok: bool

    def __getitem__(self, key: str) -> Any:
        return getattr(self, key)


class PieceBackend:
    """Direct-sync backend over a single PieceTable.

    Mirrors the JS PieceBackend: applies edits synchronously to the piece
    table and defers structural re-scanning.  Block positions are NOT
    maintained eagerly — that would cost O(blocks × edits) — but are
    recomputed from the current document text when scan() is called.

    Uses its own _scan_needed flag so that a call to text() (which resets
    the PieceTable's internal dirty flag) does not suppress the re-scan
    that scan() must trigger next.
    """

    def __init__(self):
        self.name = "PieceTable (direct)"
        self.model = PieceTable("")
        self.position_shifts = PositionShiftIndex()
        self.blocks: list[FencedBlock] = []
        self.next_block_id: int = 1
        self.revision: int = 0
        self.structure_cb: Callable[..., None] | None = None
        self._scan_needed: bool = False
        self.stats: dict[str, int] = {
            "applied": 0, "dropped": 0, "ops": 0, "coalesced": 0,
        }

    # ── public API ──────────────────────────────────────────────────────

    def reset(self, text: str) -> None:
        self.model.reset(text)
        self._scan_needed = False
        self.blocks, self.next_block_id = assign_stable_ids(
            [], scan_structure(text), self.next_block_id
        )
        self.position_shifts.reset(len(self.blocks))
        self.revision += 1

    def text(self) -> str:
        return self.model.to_string()

    def scan(self) -> list[FencedBlock]:
        """Return current block layout, re-scanning if any edit happened since
        the last scan (tracked by _scan_needed, NOT by the model's internal
        dirty flag which to_string() clears)."""
        if self._scan_needed:
            self._refresh_ranges()
            self._scan_needed = False
        return self.blocks

    def on_structure(self, cb: Callable[..., None]) -> None:
        self.structure_cb = cb

    def apply_edit(self, edit: dict[str, Any]) -> EditResult:
        """Apply an edit synchronously.  No eager block-offset transforms
        — block positions are lazily recomputed on next scan()."""
        start, end = edit["start"], edit["end"]
        inserted = edit.get("inserted", "")
        length = len(self.model)
        s = max(0, min(start, length))
        e = max(s, min(end, length))
        removed = self.model.slice(s, e)
        self.model.replace(s, e, inserted)
        self.revision += 1
        self._scan_needed = True
        self.stats["applied"] += 1
        self.stats["ops"] += 1
        delta = len(inserted) - (e - s)
        return EditResult(s, e, inserted, removed, delta, True)

    # ── internals ───────────────────────────────────────────────────────

    def _refresh_ranges(self) -> None:
        """Re-scan the full text and assign stable block IDs."""
        text = self.model.to_string()
        found = scan_structure(text)
        self.blocks, self.next_block_id = assign_stable_ids(
            self.blocks, found, self.next_block_id
        )
        self.position_shifts.reset(len(self.blocks))
