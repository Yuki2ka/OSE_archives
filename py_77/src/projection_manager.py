"""Coordinates document projections, originals, and optional file bindings."""

from __future__ import annotations

from dataclasses import dataclass
import hashlib
from pathlib import Path
from typing import Any, Protocol

from .file_system_registry import FileBinding, FileChange, FileSystemRegistry
from .originals_store import OriginalsStore
from .telemetry import log_event
from .projections import (
    Base64Projection,
    FullProjection,
    ImageCodec,
    ImageInfo,
    ImageStatisticsProjection,
    PreviewProjection,
    Projection,
    ProjectionError,
    ProjectionType,
    SignaturesProjection,
    StatisticsProjection,
)


class ProjectionBackend(Protocol):
    def text(self) -> str:
        ...

    def scan(self) -> list[Any]:
        ...

    def apply_edit(self, edit: dict[str, Any]) -> Any:
        ...


class BlockNotFoundError(LookupError):
    """The requested block no longer exists in the active document."""


@dataclass(frozen=True)
class ProjectionState:
    block_id: str
    projection_type: ProjectionType


class ProjectionManager:
    """Apply loss-aware block projections through a single text authority.

    The supplied backend remains the only mutable document source.  This class
    reads its current block offsets immediately before every replacement and
    calls ``backend.apply_edit`` for every mutation; it never retains a detached
    text buffer.
    """

    def __init__(
        self,
        backend: ProjectionBackend,
        *,
        working_root: str | Path,
        originals: OriginalsStore | None = None,
        file_registry: FileSystemRegistry | None = None,
        image_max_bytes: int = 20 * 1024 * 1024,
    ):
        self.backend = backend
        self.working_root = Path(working_root).expanduser().resolve()
        self.originals = originals if originals is not None else OriginalsStore()
        self.files = file_registry if file_registry is not None else FileSystemRegistry(self.working_root)
        self.images = ImageCodec(self.working_root, max_bytes=image_max_bytes)
        self._states: dict[str, ProjectionType] = {}

    def set_working_root(self, working_root: str | Path) -> Path:
        """Change the base directory used for future relative paths and images.

        Existing bindings retain their absolute resolved targets.  New links and
        relative image references use the newly selected root immediately.
        """
        root = Path(working_root).expanduser().resolve()
        root.mkdir(parents=True, exist_ok=True)
        self.working_root = root
        self.files.set_working_root(root)
        self.images.working_root = root
        return root

    def state(self, block_id: str) -> ProjectionState | None:
        try:
            kind = self._recover_state(block_id)
        except BlockNotFoundError:
            return None
        return ProjectionState(block_id, kind) if kind is not None else None

    def projected_block_ids(self) -> tuple[str, ...]:
        """Return live IDs with an active non-full projection."""
        result = set(self._states)
        for block in self.backend.scan():
            block_id = str(getattr(block, "id", ""))
            if block_id and self._recover_state(block_id) is not None:
                result.add(block_id)
        return tuple(result)

    def apply(self, block_id: str, projection_type: ProjectionType | str) -> str:
        """Switch a block to a new representation and return its active text."""
        target_type = ProjectionType(projection_type)
        if target_type is ProjectionType.FULL:
            return self.restore(block_id)

        previous_type = self._recover_state(block_id)
        original = self._materialize_current(block_id)
        projection = self._projection_for(target_type, original)
        represented = projection.to_represented_text(original)
        block = self._block(block_id)
        # Store before replacing the source document so a failed UI update never
        # discards the recovery value.  The represented digest and source
        # anchor let us recover after a parser/backend reallocates a live ID.
        self.originals.set(
            block_id,
            original,
            metadata={
                "active_projection": target_type.value,
                "anchor_start": int(block.body_start),
                "represented_sha256": self._digest(represented),
            },
        )
        self._replace_body(block_id, represented)
        self._states[block_id] = target_type
        log_event(
            "projection_applied",
            block_id=block_id,
            projection=target_type.value,
            previous_projection=previous_type.value if previous_type else None,
            original_chars=len(original),
            represented_chars=len(represented),
        )
        return represented

    def restore(self, block_id: str) -> str:
        """Restore full text, merging supported edits made while folded."""
        previous_type = self._recover_state(block_id)
        entry = self.originals.get(block_id)
        original = self._materialize_current(block_id)
        self._replace_body(block_id, original)
        self._states.pop(block_id, None)
        self.originals.delete(block_id)
        log_event(
            "projection_restored",
            block_id=block_id,
            projection=previous_type.value if previous_type else ProjectionType.FULL.value,
            merged=bool(entry is not None and entry.full_text != original),
            restored_chars=len(original),
        )
        return original

    def preview_info(self, block_id: str) -> ImageInfo:
        original = self._materialize_current(block_id)
        return self.images.inspect(original)

    def link_to_file(
        self,
        block_id: str,
        path: str | Path,
        *,
        allow_external: bool = False,
    ) -> FileBinding:
        """Link the full source behind a block and immediately write it to disk."""
        content = self._materialize_current(block_id)
        return self.files.link(block_id, path, content, allow_external=allow_external)

    def sync_to_disk(self, block_id: str) -> FileBinding:
        """Write the current full form of a linked block to its bound file."""
        return self.files.write_bound(block_id, self._materialize_current(block_id))

    def unlink_file(self, block_id: str) -> None:
        self.files.unlink(block_id)

    def poll_file_changes(self) -> list[FileChange]:
        return self.files.poll()

    def accept_external_change(self, change: FileChange) -> str:
        """Accept a detected file change after the caller has shown a prompt.

        External file content is treated as full-form text.  When the block is
        currently projected, the active document remains in that projection,
        but it is regenerated from the accepted full source.
        """
        if change.kind == "deleted" or change.content is None:
            raise ProjectionError("a deleted linked file cannot be imported as block text")
        self._block(change.block_id)
        active_type = self._states.get(change.block_id)
        self.originals.set(
            change.block_id,
            change.content,
            metadata={"active_projection": active_type.value if active_type else ProjectionType.FULL.value},
        )
        if active_type is None:
            replacement = change.content
            self.originals.delete(change.block_id)
        else:
            replacement = self._projection_for(active_type, change.content).to_represented_text(change.content)
        self._replace_body(change.block_id, replacement)
        self.files.acknowledge_external(change.block_id, change.content)
        return replacement

    def save_image_to_path(
        self,
        block_id: str,
        path: str | Path,
        *,
        allow_external: bool = False,
    ) -> str:
        """Write an image data/path reference to disk and replace it with a path.

        No hidden disk write happens during Base64 conversion.  This explicit
        method performs the write, then switches the active block back to a
        portable relative path when possible.
        """
        full_source = self._materialize_current(block_id)
        _, payload = self.images.read(full_source)
        target = self.files.write_bytes(path, payload, allow_external=allow_external)
        try:
            document_reference = target.relative_to(self.working_root).as_posix()
        except ValueError:
            document_reference = target.as_uri()
        self._replace_body(block_id, document_reference)
        self._states.pop(block_id, None)
        self.originals.delete(block_id)
        return document_reference

    def discard_missing_blocks(self) -> list[str]:
        """Drop out-of-band state only for blocks that no longer parse.

        A UI may call this after a structural edit.  It returns removed IDs so
        it can warn before irrevocably clearing their recoverable originals.
        """
        existing = {str(getattr(block, "id", "")) for block in self.backend.scan()}
        missing = [block_id for block_id in self._states if block_id not in existing]
        for block_id in missing:
            self._states.pop(block_id, None)
            self.originals.delete(block_id)
            self.files.unlink(block_id)
        return missing

    def _materialize_current(self, block_id: str) -> str:
        block = self._block(block_id)
        current = self._body_text(block)
        active_type = self._recover_state(block_id, block=block, current=current)
        if active_type is None:
            return current
        entry = self.originals.get(block_id)
        if entry is None:
            raise ProjectionError(f"missing original content for projected block {block_id!r}")
        projection = self._projection_for(active_type, entry.full_text)
        full = projection.merge_edits(current, entry.full_text)
        metadata = dict(entry.metadata)
        metadata.update({
            "active_projection": active_type.value,
            "anchor_start": int(block.body_start),
            "represented_sha256": self._digest(current),
        })
        if full != entry.full_text or metadata != entry.metadata:
            self.originals.set(block_id, full, metadata=metadata)
        return full

    @staticmethod
    def _digest(text: str) -> str:
        return hashlib.blake2b(text.encode("utf-8")).hexdigest()

    def _recover_state(
        self,
        block_id: str,
        *,
        block: Any | None = None,
        current: str | None = None,
    ) -> ProjectionType | None:
        """Recover a projection when a backend has reallocated a block ID.

        IDs are authoritative only for a live backend session.  The cache also
        records a represented-content digest and a source anchor, so a changed
        ID can be reattached only when the current representation uniquely
        proves the association (or, for edited Base64, has one nearby anchor).
        """
        remembered = self._states.get(block_id)
        if remembered is not None:
            return remembered
        if block is None:
            block = self._block(block_id)
        if current is None:
            current = self._body_text(block)
        digest = self._digest(current)
        direct = self.originals.get(block_id)
        if direct is not None:
            try:
                kind = ProjectionType(direct.metadata.get("active_projection"))
            except (TypeError, ValueError):
                kind = None
            edited_base64_near_anchor = (
                kind is ProjectionType.BASE64
                and current.lstrip().startswith("data:image/")
                and abs(int(direct.metadata.get("anchor_start", -10**9)) - int(block.body_start)) <= 512
            )
            if (
                kind is not None
                and kind is not ProjectionType.FULL
                and (direct.metadata.get("represented_sha256") == digest or edited_base64_near_anchor)
            ):
                self._states[block_id] = kind
                return kind
        candidates = []
        for entry in self.originals.snapshot().values():
            try:
                kind = ProjectionType(entry.metadata.get("active_projection"))
            except (TypeError, ValueError):
                continue
            if kind is ProjectionType.FULL:
                continue
            if entry.metadata.get("represented_sha256") == digest:
                candidates.append((entry, kind))
        # A user may edit a Base64 value.  Its digest then changes, but the
        # source anchor remains a conservative recovery hint as long as there
        # is exactly one nearby Base64 candidate.
        if not candidates and current.lstrip().startswith("data:image/"):
            for entry in self.originals.snapshot().values():
                try:
                    kind = ProjectionType(entry.metadata.get("active_projection"))
                except (TypeError, ValueError):
                    continue
                if kind is ProjectionType.BASE64 and abs(int(entry.metadata.get("anchor_start", -10**9)) - int(block.body_start)) <= 512:
                    candidates.append((entry, kind))
        if len(candidates) != 1:
            return None
        entry, kind = candidates[0]
        metadata = dict(entry.metadata)
        metadata.update({"anchor_start": int(block.body_start), "represented_sha256": digest})
        self.originals.set(block_id, entry.full_text, metadata=metadata)
        if entry.block_id != block_id:
            self.originals.delete(entry.block_id)
        self._states[block_id] = kind
        return kind

    def _projection_for(self, projection_type: ProjectionType, original: str) -> Projection:
        if projection_type is ProjectionType.FULL:
            return FullProjection()
        if projection_type is ProjectionType.SIGNATURES:
            return SignaturesProjection()
        if projection_type is ProjectionType.BASE64:
            return Base64Projection(self.images)
        if projection_type is ProjectionType.PREVIEW:
            return PreviewProjection(self.images)
        if projection_type is ProjectionType.STATS:
            # A local path or data URL gets binary metrics; ordinary code/text
            # gets Unicode text metrics.  Failure to resolve a path means it is
            # ordinary text rather than an image reference.
            try:
                self.images.inspect(original)
            except ProjectionError:
                return StatisticsProjection()
            return ImageStatisticsProjection(self.images)
        raise ProjectionError(f"unsupported projection type: {projection_type}")

    def _block(self, block_id: str) -> Any:
        for block in self.backend.scan():
            if str(getattr(block, "id", "")) == block_id:
                return block
        raise BlockNotFoundError(f"block {block_id!r} was not found")

    def _body_text(self, block: Any) -> str:
        text = self.backend.text()
        return text[int(block.body_start):int(block.body_end)]

    def _replace_body(self, block_id: str, replacement: str) -> None:
        block = self._block(block_id)
        result = self.backend.apply_edit({
            "start": int(block.body_start),
            "end": int(block.body_end),
            "inserted": replacement,
        })
        if isinstance(result, dict):
            ok = bool(result.get("ok", True))
        else:
            ok = bool(getattr(result, "ok", True))
        if not ok:
            raise ProjectionError("backend rejected projected document replacement")
