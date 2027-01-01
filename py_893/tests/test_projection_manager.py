from __future__ import annotations

import base64
from pathlib import Path

import pytest

from src.file_system_registry import FileBindingError, FileSystemRegistry
from src.originals_store import OriginalsStore
from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.projection_manager import ProjectionManager
from src.projections import ProjectionMergeConflict, ProjectionType


PYTHON_SOURCE = """def greet(name: str) -> str:
    return f\"Hello {name}\"


class Box:
    def value(self, number: int) -> int:
        return number
"""


def code_document(name: str, body: str) -> str:
    return f"{name}\n```\n{body}\n```\n"


def manager_for(tmp_path: Path, body: str = PYTHON_SOURCE):
    backend = PieceBackend()
    backend.reset(code_document("main.py", body))
    manager = ProjectionManager(backend, working_root=tmp_path)
    block_id = backend.scan()[0].id
    return backend, manager, block_id


def block_body(backend: PieceBackend, block_id: str) -> str:
    block = next(item for item in backend.scan() if item.id == block_id)
    return backend.text()[block.body_start:block.body_end]


def replace_block_body(backend: PieceBackend, block_id: str, text: str) -> None:
    block = next(item for item in backend.scan() if item.id == block_id)
    backend.apply_edit({"start": block.body_start, "end": block.body_end, "inserted": text})


class TestProjectionManager:
    def test_signatures_round_trip_merges_valid_header_edits(self, tmp_path: Path):
        backend, manager, block_id = manager_for(tmp_path)

        shown = manager.apply(block_id, ProjectionType.SIGNATURES)
        assert shown == (
            "def greet(name: str) -> str: ...\n"
            "class Box: ...\n"
            "    def value(self, number: int) -> int: ..."
        )
        assert block_body(backend, block_id) == shown
        assert manager.originals.get(block_id).full_text == PYTHON_SOURCE

        replace_block_body(backend, block_id, shown.replace("name: str", "person: str"))
        restored = manager.restore(block_id)

        assert "def greet(person: str) -> str:" in restored
        assert 'return f"Hello {name}"' in restored
        assert block_body(backend, block_id) == restored
        assert manager.state(block_id) is None
        assert not manager.originals.has(block_id)

    def test_language_fence_is_available_to_piece_backend_projections(self, tmp_path: Path):
        backend = PieceBackend()
        backend.reset(f"main.py\n```python\n{PYTHON_SOURCE}\n```\n")
        block_id = backend.scan()[0].id
        manager = ProjectionManager(backend, working_root=tmp_path)

        assert manager.apply(block_id, ProjectionType.SIGNATURES).startswith("def greet(name: str)")
        assert manager.restore(block_id) == PYTHON_SOURCE

    def test_slot_backend_uses_the_same_projection_contract(self, tmp_path: Path):
        backend = SlotBackend()
        backend.reset(code_document("main.py", PYTHON_SOURCE))
        block_id = backend.scan()[0].id
        manager = ProjectionManager(backend, working_root=tmp_path)

        manager.apply(block_id, ProjectionType.SIGNATURES)
        assert block_body(backend, block_id).startswith("def greet(name: str)")
        assert manager.restore(block_id) == PYTHON_SOURCE
        assert block_body(backend, block_id) == PYTHON_SOURCE

    def test_statistics_edits_are_rejected_without_losing_original(self, tmp_path: Path):
        backend, manager, block_id = manager_for(tmp_path)
        stats = manager.apply(block_id, ProjectionType.STATS)
        assert stats.startswith("Statistics\ncharacters:")

        replace_block_body(backend, block_id, stats + "\nuser edit")
        with pytest.raises(ProjectionMergeConflict):
            manager.restore(block_id)

        assert manager.originals.get(block_id).full_text == PYTHON_SOURCE
        assert block_body(backend, block_id).endswith("user edit")

    def test_linked_file_uses_full_source_even_while_folded(self, tmp_path: Path):
        backend, manager, block_id = manager_for(tmp_path)
        manager.apply(block_id, ProjectionType.SIGNATURES)

        binding = manager.link_to_file(block_id, "src/main.py")
        output = Path(binding.file_path)
        assert output == tmp_path / "src" / "main.py"
        assert output.read_text(encoding="utf-8") == PYTHON_SOURCE
        assert manager.state(block_id).projection_type is ProjectionType.SIGNATURES

    def test_disk_changes_are_reported_then_explicitly_accepted(self, tmp_path: Path):
        backend, manager, block_id = manager_for(tmp_path)
        binding = manager.link_to_file(block_id, "src/main.py")
        path = Path(binding.file_path)
        externally_changed = "print('from disk')\n"
        path.write_text(externally_changed, encoding="utf-8")

        changes = manager.poll_file_changes()
        assert len(changes) == 1
        assert changes[0].kind == "modified"
        assert block_body(backend, block_id) == PYTHON_SOURCE

        manager.accept_external_change(changes[0])
        assert block_body(backend, block_id) == externally_changed
        assert manager.poll_file_changes() == []

    def test_manager_can_change_root_for_future_relative_bindings(self, tmp_path: Path):
        backend, manager, block_id = manager_for(tmp_path)
        new_root = tmp_path / "chosen-project"
        assert manager.set_working_root(new_root) == new_root

        binding = manager.link_to_file(block_id, "main.py")
        assert Path(binding.file_path) == new_root / "main.py"
        assert (new_root / "main.py").read_text(encoding="utf-8") == PYTHON_SOURCE

    def test_registry_rejects_new_paths_outside_working_root(self, tmp_path: Path):
        registry = FileSystemRegistry(tmp_path)
        with pytest.raises(FileBindingError):
            registry.link("b1", tmp_path.parent / "outside.py", "x")

    def test_registry_allows_an_existing_absolute_external_file(self, tmp_path: Path):
        root = tmp_path / "working"
        external = tmp_path / "external.py"
        external.write_text("old", encoding="utf-8")
        registry = FileSystemRegistry(root)

        binding = registry.link("b1", external, "new")
        assert binding.allow_external is True
        assert external.read_text(encoding="utf-8") == "new"
        registry.write_bound("b1", "updated")
        assert external.read_text(encoding="utf-8") == "updated"

    def test_registry_rebases_persisted_absolute_bindings_to_a_new_root(self, tmp_path: Path):
        original_root = tmp_path / "original-root"
        new_root = tmp_path / "new-root"
        state_path = tmp_path / "state" / "bindings.json"
        first = FileSystemRegistry(original_root, state_path)
        first.link("block-1", "src/main.py", "first")

        rebased = FileSystemRegistry(new_root, state_path)
        binding = rebased.binding("block-1")
        assert binding is not None
        assert binding.allow_external is True
        rebased.write_bound("block-1", "second")
        assert (original_root / "src" / "main.py").read_text(encoding="utf-8") == "second"

    def test_json_stores_reload_originals_and_bindings(self, tmp_path: Path):
        originals_path = tmp_path / ".editor" / "originals.json"
        bindings_path = tmp_path / ".editor" / "bindings.json"
        originals = OriginalsStore(originals_path)
        originals.set("block-9", "full body", metadata={"projection": "stats"})
        registry = FileSystemRegistry(tmp_path, bindings_path)
        registry.link("block-9", "saved.txt", "full body")

        reloaded_originals = OriginalsStore(originals_path)
        reloaded_registry = FileSystemRegistry(tmp_path, bindings_path)
        assert reloaded_originals.get("block-9").full_text == "full body"
        assert Path(reloaded_registry.binding("block-9").file_path).read_text() == "full body"


class TestImageProjections:
    def test_base64_restore_survives_manager_restart_with_persisted_cache(self, tmp_path: Path):
        image = tmp_path / "persisted.png"
        image.write_bytes(b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"\x00\x00\x00\x01\x00\x00\x00\x01")
        backend, _, block_id = manager_for(tmp_path, "persisted.png")
        state_path = tmp_path / ".singletext" / "projection-originals.json"
        first = ProjectionManager(backend, working_root=tmp_path, originals=OriginalsStore(state_path))
        first.apply(block_id, ProjectionType.BASE64)

        restarted = ProjectionManager(backend, working_root=tmp_path, originals=OriginalsStore(state_path))
        assert restarted.restore(block_id) == "persisted.png"
        assert block_body(backend, block_id) == "persisted.png"

    def test_base64_restore_recovers_when_a_backend_reallocates_block_id(self, tmp_path: Path):
        image = tmp_path / "pixel.png"
        image_bytes = b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"\x00\x00\x00\x01\x00\x00\x00\x01"
        image.write_bytes(image_bytes)
        backend, manager, block_id = manager_for(tmp_path, "pixel.png")

        manager.apply(block_id, ProjectionType.BASE64)
        # Simulate a reparsing backend that reports the same range under a new
        # live ID. The manager must prove the association by representation
        # digest rather than silently losing the out-of-band original.
        backend.blocks[0].id = "reallocated-image-block"
        manager._states.clear()

        assert manager.restore("reallocated-image-block") == "pixel.png"
        assert block_body(backend, "reallocated-image-block") == "pixel.png"

    def test_path_base64_round_trip_and_explicit_save(self, tmp_path: Path):
        image = tmp_path / "assets" / "pixel.png"
        image.parent.mkdir()
        # PNG signature, IHDR length/type, and a 1x1 IHDR payload are sufficient
        # for the standard-library metadata reader used by the projection.
        image_bytes = b"\x89PNG\r\n\x1a\n" + b"\x00\x00\x00\rIHDR" + b"\x00\x00\x00\x01\x00\x00\x00\x01"
        image.write_bytes(image_bytes)
        backend, manager, block_id = manager_for(tmp_path, "assets/pixel.png")

        encoded = manager.apply(block_id, ProjectionType.BASE64)
        assert encoded.startswith("data:image/png;base64,")
        assert base64.b64decode(encoded.split(",", 1)[1]) == image_bytes
        assert manager.restore(block_id) == "assets/pixel.png"

        manager.apply(block_id, ProjectionType.BASE64)
        reference = manager.save_image_to_path(block_id, "exported/copy.png")
        assert reference == "exported/copy.png"
        assert (tmp_path / reference).read_bytes() == image_bytes
        assert block_body(backend, block_id) == reference

    def test_image_statistics_and_preview_inspect_binary_not_path_characters(self, tmp_path: Path):
        image = tmp_path / "pixel.gif"
        image_bytes = b"GIF89a" + (2).to_bytes(2, "little") + (3).to_bytes(2, "little")
        image.write_bytes(image_bytes)
        _, manager, block_id = manager_for(tmp_path, "pixel.gif")

        info = manager.preview_info(block_id)
        assert (info.mime_type, info.width, info.height) == ("image/gif", 2, 3)
        stats = manager.apply(block_id, ProjectionType.STATS)
        assert "Image statistics" in stats
        assert "dimensions: 2x3" in stats
