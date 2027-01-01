"""Python editing backends and out-of-band projection services."""

from .file_system_registry import FileBinding, FileBindingError, FileChange, FileSystemRegistry
from .message_buffer import MessageBuffer
from .originals_store import OriginalEntry, OriginalsStore
from .projection_manager import BlockNotFoundError, ProjectionManager, ProjectionState
from .projections import (
    ImageCodec,
    ImageInfo,
    ProjectionError,
    ProjectionMergeConflict,
    ProjectionType,
)

__all__ = [
    "BlockNotFoundError",
    "FileBinding",
    "FileBindingError",
    "FileChange",
    "FileSystemRegistry",
    "ImageCodec",
    "ImageInfo",
    "MessageBuffer",
    "OriginalEntry",
    "OriginalsStore",
    "ProjectionError",
    "ProjectionManager",
    "ProjectionMergeConflict",
    "ProjectionState",
    "ProjectionType",
]
