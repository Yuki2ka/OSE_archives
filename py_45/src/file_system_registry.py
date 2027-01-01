"""Safe, digest-based bindings between live document blocks and disk files."""

from __future__ import annotations

from dataclasses import asdict, dataclass
import hashlib
import json
import os
from pathlib import Path
import tempfile
import threading
import time
from typing import Literal

from .telemetry import log_event


class FileBindingError(ValueError):
    """Raised when a requested disk operation is unsafe or invalid."""


@dataclass
class FileBinding:
    block_id: str
    file_path: str
    active: bool = True
    # Existing absolute external files are accepted as an explicit local-file
    # selection; the binding records that approval for future synchronization.
    allow_external: bool = False
    content_digest: str = ""
    last_synced_mtime_ns: int | None = None
    updated_at: float = 0.0


@dataclass(frozen=True)
class FileChange:
    block_id: str
    path: Path
    kind: Literal["modified", "deleted"]
    content: str | None
    digest: str | None


class FileSystemRegistry:
    """Registry for explicit file bindings.

    Paths are constrained to ``working_root`` by default.  An absolute local
    file that already exists may also be linked or read outside that root; this
    is treated as an explicit user choice and is persisted with the binding.
    ``allow_external=True`` is required to create a new path outside the root.
    File changes are detected by content digest, not timestamps alone, so rapid
    edits and coarse timestamp resolutions do not suppress a conflict warning.
    ``poll`` never overwrites either side; its result must be accepted by the
    user or caller explicitly.
    """

    def __init__(
        self,
        working_root: str | Path,
        state_path: str | Path | None = None,
        *,
        encoding: str = "utf-8",
    ):
        self.working_root = Path(working_root).expanduser().resolve()
        self.working_root.mkdir(parents=True, exist_ok=True)
        self.state_path = Path(state_path).expanduser() if state_path is not None else None
        self.encoding = encoding
        self._bindings: dict[str, FileBinding] = {}
        self._lock = threading.RLock()
        if self.state_path is not None:
            self._load()

    def set_working_root(self, working_root: str | Path) -> Path:
        """Set the root for future relative paths without breaking old links."""
        root = Path(working_root).expanduser().resolve()
        root.mkdir(parents=True, exist_ok=True)
        with self._lock:
            self.working_root = root
            for binding in self._bindings.values():
                if not self._is_within_working_root(Path(binding.file_path).resolve(strict=False)):
                    # The user selected this binding while a previous root was
                    # active; keep it writable even if the file is recreated.
                    binding.allow_external = True
            self._save()
        return root

    @staticmethod
    def digest(content: str | bytes) -> str:
        data = content.encode("utf-8") if isinstance(content, str) else content
        return hashlib.sha256(data).hexdigest()

    def binding(self, block_id: str) -> FileBinding | None:
        with self._lock:
            value = self._bindings.get(block_id)
            return FileBinding(**asdict(value)) if value is not None else None

    def bindings(self) -> list[FileBinding]:
        with self._lock:
            return [FileBinding(**asdict(binding)) for binding in self._bindings.values()]

    def resolve_path(self, path: str | Path, *, allow_external: bool = False) -> Path:
        raw = Path(path).expanduser()
        candidate = raw if raw.is_absolute() else self.working_root / raw
        # resolve() follows existing symlinks and resolves parent components for
        # a not-yet-created target, preventing a symlink escape from the root.
        candidate = candidate.resolve(strict=False)
        if self._is_within_working_root(candidate):
            return candidate
        # An existing absolute file is a deliberate local-file selection.  We
        # permit it without a separate flag, but do not allow a relative path
        # to escape the root or a nonexistent external target to be created by
        # accident.  The binding records this external approval for later sync.
        if raw.is_absolute() and candidate.exists():
            return candidate
        if allow_external:
            return candidate
        raise FileBindingError(
            "outside-root paths must be existing absolute local files or use allow_external=True"
        )

    def _is_within_working_root(self, candidate: Path) -> bool:
        try:
            candidate.relative_to(self.working_root)
        except ValueError:
            return False
        return True

    def link(
        self,
        block_id: str,
        path: str | Path,
        content: str,
        *,
        allow_external: bool = False,
    ) -> FileBinding:
        if not block_id:
            raise FileBindingError("block_id must not be empty")
        target = self.resolve_path(path, allow_external=allow_external)
        external = allow_external or not self._is_within_working_root(target)
        self._atomic_write_text(target, content)
        binding = self._record_synced(
            block_id,
            target,
            content,
            active=True,
            allow_external=external,
        )
        log_event(
            "file_binding_created",
            block_id=block_id,
            path=str(target),
            external=external,
            content_sha256=binding.content_digest,
            content_chars=len(content),
        )
        return binding

    def bind_existing(
        self,
        block_id: str,
        path: str | Path,
        content: str,
        *,
        allow_external: bool = False,
    ) -> FileBinding:
        """Record a disk→document binding without writing to disk.

        Used by the explorer when a file's on-disk content was just imported
        into a block: the file already matches the block, so only the digest
        baseline is recorded (poll() then detects future external edits).
        """
        if not block_id:
            raise FileBindingError("block_id must not be empty")
        target = self.resolve_path(path, allow_external=allow_external)
        external = allow_external or not self._is_within_working_root(target)
        binding = self._record_synced(
            block_id,
            target,
            content,
            active=True,
            allow_external=external,
        )
        log_event(
            "file_binding_imported",
            block_id=block_id,
            path=str(target),
            external=external,
            content_sha256=binding.content_digest,
            content_chars=len(content),
        )
        return binding

    def unlink_by_path(self, path: str | Path) -> None:
        """Drop every binding that resolves to *path* (block may be gone)."""
        wanted = Path(path).expanduser().resolve(strict=False)
        with self._lock:
            stale = [
                block_id for block_id, binding in self._bindings.items()
                if Path(binding.file_path).expanduser().resolve(strict=False) == wanted
            ]
            for block_id in stale:
                del self._bindings[block_id]
            if stale:
                self._save()

    def write_bound(self, block_id: str, content: str) -> FileBinding:
        with self._lock:
            binding = self._bindings.get(block_id)
            if binding is None or not binding.active:
                raise FileBindingError(f"block {block_id!r} is not linked to disk")
            target = self.resolve_path(binding.file_path, allow_external=binding.allow_external)
        self._atomic_write_text(target, content)
        updated = self._record_synced(
            block_id,
            target,
            content,
            active=True,
            allow_external=binding.allow_external,
        )
        log_event(
            "file_binding_updated",
            block_id=block_id,
            path=str(target),
            external=binding.allow_external,
            content_sha256=updated.content_digest,
            content_chars=len(content),
        )
        return updated

    def write_bytes(
        self,
        path: str | Path,
        content: bytes,
        *,
        allow_external: bool = False,
    ) -> Path:
        target = self.resolve_path(path, allow_external=allow_external)
        self._atomic_write_bytes(target, content)
        return target

    def unlink(self, block_id: str) -> None:
        with self._lock:
            if block_id in self._bindings:
                del self._bindings[block_id]
                self._save()

    def poll(self) -> list[FileChange]:
        """Return unacknowledged external changes without applying them."""
        changes: list[FileChange] = []
        with self._lock:
            active = [FileBinding(**asdict(value)) for value in self._bindings.values() if value.active]
        for binding in active:
            path = self.resolve_path(binding.file_path, allow_external=binding.allow_external)
            try:
                content = path.read_text(encoding=self.encoding)
            except FileNotFoundError:
                changes.append(FileChange(binding.block_id, path, "deleted", None, None))
                log_event(
                    "file_binding_conflict_detected",
                    block_id=binding.block_id,
                    path=str(path),
                    kind="deleted",
                    previous_sha256=binding.content_digest,
                )
                continue
            except UnicodeDecodeError as exc:
                raise FileBindingError(f"linked file is not {self.encoding} text: {path}") from exc
            except OSError as exc:
                raise FileBindingError(f"cannot read linked file: {path}") from exc
            digest = self.digest(content)
            if digest != binding.content_digest:
                changes.append(FileChange(binding.block_id, path, "modified", content, digest))
                log_event(
                    "file_binding_conflict_detected",
                    block_id=binding.block_id,
                    path=str(path),
                    kind="modified",
                    previous_sha256=binding.content_digest,
                    detected_sha256=digest,
                    content_chars=len(content),
                )
        return changes

    def acknowledge_external(self, block_id: str, content: str) -> FileBinding:
        """Mark an externally supplied content value as the new disk baseline."""
        with self._lock:
            binding = self._bindings.get(block_id)
            if binding is None:
                raise FileBindingError(f"block {block_id!r} is not linked to disk")
            path = self.resolve_path(binding.file_path, allow_external=binding.allow_external)
        updated = self._record_synced(
            block_id,
            path,
            content,
            active=True,
            allow_external=binding.allow_external,
        )
        log_event(
            "file_binding_updated",
            block_id=block_id,
            path=str(path),
            external=binding.allow_external,
            reason="external_change_accepted",
            content_sha256=updated.content_digest,
            content_chars=len(content),
        )
        return updated

    def _record_synced(
        self,
        block_id: str,
        target: Path,
        content: str,
        *,
        active: bool,
        allow_external: bool,
    ) -> FileBinding:
        try:
            mtime_ns = target.stat().st_mtime_ns
        except OSError:
            mtime_ns = None
        value = FileBinding(
            block_id=block_id,
            file_path=str(target),
            active=active,
            allow_external=allow_external,
            content_digest=self.digest(content),
            last_synced_mtime_ns=mtime_ns,
            updated_at=time.time(),
        )
        with self._lock:
            self._bindings[block_id] = value
            self._save()
            return FileBinding(**asdict(value))

    def _atomic_write_text(self, target: Path, content: str) -> None:
        self._atomic_write_bytes(target, content.encode(self.encoding))

    @staticmethod
    def _atomic_write_bytes(target: Path, content: bytes) -> None:
        target.parent.mkdir(parents=True, exist_ok=True)
        fd, temporary_name = tempfile.mkstemp(prefix=f".{target.name}.", suffix=".tmp", dir=target.parent)
        try:
            with os.fdopen(fd, "wb") as stream:
                stream.write(content)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(temporary_name, target)
        except BaseException:
            try:
                os.unlink(temporary_name)
            except FileNotFoundError:
                pass
            raise

    def _load(self) -> None:
        assert self.state_path is not None
        try:
            raw = json.loads(self.state_path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return
        except (OSError, json.JSONDecodeError) as exc:
            raise FileBindingError(f"cannot read file registry {self.state_path}") from exc
        if not isinstance(raw, dict) or raw.get("version") != 1:
            raise FileBindingError(f"unsupported file registry format in {self.state_path}")
        root = raw.get("working_root")
        if not isinstance(root, str):
            raise FileBindingError(f"invalid working root in {self.state_path}")
        rebased = root != str(self.working_root)
        if rebased:
            # Bindings store fully resolved absolute paths. A project can be
            # moved or a user can select another root, so rejecting the entire
            # registry is unnecessary and loses recoverable links. Paths that
            # were internal to the previous root become explicit external
            # bindings under the new root.
            log_event(
                "file_registry_root_rebased",
                state_path=str(self.state_path),
                previous_root=root,
                working_root=str(self.working_root),
            )
        values = raw.get("bindings", {})
        if not isinstance(values, dict):
            raise FileBindingError(f"invalid bindings in {self.state_path}")
        for block_id, payload in values.items():
            if not isinstance(block_id, str) or not isinstance(payload, dict):
                raise FileBindingError(f"invalid binding in {self.state_path}")
            try:
                value = FileBinding(**payload)
            except TypeError as exc:
                raise FileBindingError(f"invalid binding in {self.state_path}") from exc
            if value.block_id != block_id or not isinstance(value.allow_external, bool):
                raise FileBindingError(f"invalid block id in {self.state_path}")
            target = Path(value.file_path).expanduser().resolve(strict=False)
            if rebased and not self._is_within_working_root(target):
                value.allow_external = True
            # Validate every persisted location before it can be used by poll
            # or write_bound after a restart. Rebased links keep explicit
            # external permission even when their previous file is absent.
            self.resolve_path(value.file_path, allow_external=value.allow_external)
            self._bindings[block_id] = value
        if rebased:
            self._save()

    def _save(self) -> None:
        if self.state_path is None:
            return
        self.state_path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "version": 1,
            "working_root": str(self.working_root),
            "bindings": {block_id: asdict(binding) for block_id, binding in self._bindings.items()},
        }
        temporary = self.state_path.with_name(f".{self.state_path.name}.tmp")
        temporary.write_text(
            json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")),
            encoding="utf-8",
        )
        temporary.replace(self.state_path)
