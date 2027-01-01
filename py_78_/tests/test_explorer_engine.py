import tempfile
import unittest
from pathlib import Path

from src.chatml_parser import parse, START, END
from src.explorer_engine import (
    Attachment,
    AttachmentStore,
    ExplorerEngine,
    MODE_FULL,
    MODE_MIXED,
    MODE_NONE,
    MODE_SIGNATURE,
)
from src.file_system_registry import FileSystemRegistry
from src.piece_backend import PieceBackend

SAMPLE = (
    f"{START}system\nYou are terse.\n{END}\n"
    f"{START}user\nPlease look at my files.\n{END}\n"
)

PY_SOURCE = "def alpha(x):\n\treturn x\n\nclass Beta:\n\tdef gamma(self):\n\t\tpass\n"


class EngineHarness(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "src").mkdir()
        self.py_file = self.root / "src" / "mod.py"
        self.py_file.write_text(PY_SOURCE, encoding="utf-8")
        self.txt_file = self.root / "notes.txt"
        self.txt_file.write_text("plain notes\n", encoding="utf-8")
        self.backend = PieceBackend()
        self.backend.reset(SAMPLE)
        self.engine = ExplorerEngine(
            self.backend,
            self.root,
            state_path=self.root / ".state" / "attachments.json",
        )

    def tearDown(self):
        self.tmp.cleanup()

    def tree(self):
        return parse(self.backend.text())

    def user_id(self):
        return next(m["id"] for m in self.tree()["messages"] if m["role"] == "user")

    def cycle(self, path):
        result = self.engine.cycle(path, self.tree(), self.user_id())
        self.assertTrue(result.ok, result.message)
        return result


class CycleRoundTrip(EngineHarness):
    def test_full_attach_inserts_named_chunk(self):
        self.cycle(self.py_file)
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        body = self.backend.text()[block["bodyStart"]:block["bodyEnd"]]
        self.assertEqual(body, PY_SOURCE)
        self.assertEqual(self.engine.mode_for(self.py_file, self.user_id()), MODE_FULL)

    def test_full_cycle_is_byte_exact(self):
        base = self.backend.text()
        self.cycle(self.py_file)              # -> full
        after_full = self.backend.text()
        self.cycle(self.py_file)              # -> signature
        self.assertIn("def alpha(x)", self.backend.text())
        self.assertNotIn("return x", self.backend.text())
        self.cycle(self.py_file)              # -> none
        self.assertEqual(self.backend.text(), base)
        self.cycle(self.py_file)              # -> full again, same place
        self.assertEqual(self.backend.text(), after_full)

    def test_rapid_double_cycle_stable(self):
        self.cycle(self.py_file)
        first_full = self.backend.text()
        for _ in range(2):
            self.cycle(self.py_file)          # signature
            self.cycle(self.py_file)          # none
            self.cycle(self.py_file)          # full
        self.assertEqual(self.backend.text(), first_full)

    def test_unsupported_ext_skips_signature(self):
        self.cycle(self.txt_file)             # -> full
        base_len = len(self.backend.text())
        result = self.cycle(self.txt_file)    # -> none (txt has no signatures)
        self.assertEqual(result.mode, MODE_NONE)
        self.assertLess(len(self.backend.text()), base_len)

    def test_reattach_after_none_survives_other_message_edit(self):
        self.cycle(self.py_file)
        full_doc = self.backend.text()
        self.cycle(self.py_file)              # signature
        self.cycle(self.py_file)              # none
        # Edit the *system* message (before the anchor's message).
        tree = self.tree()
        system = next(m for m in tree["messages"] if m["role"] == "system")
        self.backend.apply_edit({
            "start": system["bodyStart"], "end": system["bodyStart"],
            "inserted": "PREFIX ",
        })
        self.cycle(self.py_file)              # full again
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        body = self.backend.text()[block["bodyStart"]:block["bodyEnd"]]
        self.assertEqual(body, PY_SOURCE)
        # It landed back inside the user message.
        user = next(m for m in tree["messages"] if m["role"] == "user")
        self.assertGreaterEqual(block["openStart"], user["bodyStart"])
        self.assertLessEqual(block["bodyEnd"], user["bodyEnd"])
        # Expected: identical to the original full attach, shifted by the edit.
        self.assertEqual(self.backend.text(), full_doc.replace("You are terse.", "PREFIX You are terse."))

    def test_update_attached_body_syncs_linked_chunk(self):
        """update_attached_body keeps an included config chunk in sync (the
        include-link semantics used by the model-settings block editor)."""
        self.cycle(self.txt_file)  # attach full
        tree = self.tree()
        # First edit: chunk body is "plain notes\n".
        res = self.engine.update_attached_body(self.txt_file, tree, self.message_id(), "ctx = 4096\n")
        self.assertTrue(res.ok)
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "notes.txt")
        self.assertEqual(self.backend.text()[block["bodyStart"]:block["bodyEnd"]], "ctx = 4096\n")
        # Store text refreshed -> a later signature swap sees the new content.
        res = self.engine.set_mode(self.txt_file, tree, self.message_id(), MODE_SIGNATURE)
        self.assertTrue(res.ok)
        # Not attached -> returns not-ok (no-op).
        self.engine.set_mode(self.txt_file, self.tree(), self.message_id(), MODE_NONE)
        res = self.engine.update_attached_body(self.txt_file, self.tree(), self.message_id(), "x")
        self.assertFalse(res.ok)

    def message_id(self) -> str:
        return next(m["id"] for m in self.tree()["messages"] if m["role"] == "user")

    def test_edits_in_full_mode_survive_none_cycle(self):
        self.cycle(self.py_file)
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        self.backend.apply_edit({
            "start": block["bodyStart"], "end": block["bodyStart"],
            "inserted": "# edited\n",
        })
        self.cycle(self.py_file)              # signature (captures edit)
        self.cycle(self.py_file)              # none
        self.cycle(self.py_file)              # full
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        body = self.backend.text()[block["bodyStart"]:block["bodyEnd"]]
        self.assertTrue(body.startswith("# edited\n"))

    def test_deleted_disk_file_still_round_trips(self):
        self.cycle(self.py_file)
        self.cycle(self.py_file)              # signature
        self.cycle(self.py_file)              # none
        self.py_file.unlink()
        result = self.cycle(self.py_file)     # full from cache
        self.assertEqual(result.mode, MODE_FULL)
        self.assertIn("class Beta", self.backend.text())

    def test_anchor_clamped_when_message_shrinks(self):
        filler = self.root / "filler.txt"
        filler.write_text("x\n" * 5, encoding="utf-8")
        self.cycle(self.py_file)
        self.cycle(self.py_file)
        self.cycle(self.py_file)              # none; anchor points near message end
        tree = self.tree()
        user = next(m for m in tree["messages"] if m["role"] == "user")
        # Shrink the user body drastically.
        self.backend.apply_edit({
            "start": user["bodyStart"], "end": user["bodyEnd"], "inserted": "tiny",
        })
        result = self.cycle(self.py_file)     # must clamp, not crash
        self.assertTrue(result.ok)
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        user = next(m for m in tree["messages"] if m["role"] == "user")
        self.assertGreaterEqual(block["openStart"], user["bodyStart"])


class ReconcileAndAggregate(EngineHarness):
    def test_hand_deleted_chunk_downgrades_to_none(self):
        self.cycle(self.py_file)
        tree = self.tree()
        block = next(b for b in tree["blocks"] if b["name"] == "src/mod.py")
        from src.file_blocks import chunk_span
        span = chunk_span(self.backend.text(), block)
        self.backend.apply_edit({"start": span.start, "end": span.end, "inserted": ""})
        changed = self.engine.reconcile(self.tree())
        self.assertTrue(changed)
        self.assertEqual(self.engine.mode_for(self.py_file, self.user_id()), "")
        record = self.engine.store.get("src/mod.py", self.user_id())
        self.assertIsNotNone(record)          # link kept
        self.assertEqual(record.mode, MODE_NONE)

    def test_folder_mode_aggregation(self):
        other = self.root / "src" / "other.py"
        other.write_text("def x():\n\tpass\n", encoding="utf-8")
        uid = self.user_id()
        self.cycle(self.py_file)              # full
        self.assertEqual(self.engine.folder_mode(self.root / "src", uid), MODE_FULL)
        self.engine.set_mode(other, self.tree(), uid, MODE_SIGNATURE)
        self.assertEqual(self.engine.folder_mode(self.root / "src", uid), MODE_MIXED)

    def test_same_file_in_two_messages(self):
        tree = self.tree()
        system_id = next(m["id"] for m in tree["messages"] if m["role"] == "system")
        user_id = self.user_id()
        self.engine.set_mode(self.py_file, self.tree(), user_id, MODE_FULL)
        self.engine.set_mode(self.py_file, self.tree(), system_id, MODE_SIGNATURE)
        self.assertEqual(self.engine.mode_for(self.py_file, user_id), MODE_FULL)
        self.assertEqual(self.engine.mode_for(self.py_file, system_id), MODE_SIGNATURE)
        self.assertEqual(len([b for b in self.tree()["blocks"] if b["name"] == "src/mod.py"]), 2)


class PersistenceAndRegistry(EngineHarness):
    def test_store_persists_across_restart(self):
        self.cycle(self.py_file)
        self.cycle(self.py_file)              # signature
        # New engine instance over the same state file and document.
        engine2 = ExplorerEngine(
            self.backend, self.root,
            state_path=self.root / ".state" / "attachments.json",
        )
        self.assertEqual(engine2.mode_for(self.py_file, self.user_id()), MODE_SIGNATURE)
        result = engine2.cycle(self.py_file, self.tree(), self.user_id())  # none
        self.assertTrue(result.ok)
        result = engine2.cycle(self.py_file, self.tree(), self.user_id())  # full
        self.assertIn("class Beta", self.backend.text())

    def test_registry_binding_lifecycle(self):
        registry = FileSystemRegistry(self.root, self.root / ".state" / "bindings.json")
        engine = ExplorerEngine(
            self.backend, self.root,
            state_path=self.root / ".state" / "attachments2.json",
            registry=registry,
        )
        engine.cycle(self.py_file, self.tree(), self.user_id())   # full -> bound
        self.assertEqual(len(registry.bindings()), 1)
        self.assertEqual(registry.poll(), [])                     # in sync
        # External edit is detected.
        self.py_file.write_text(PY_SOURCE + "\n# extra\n", encoding="utf-8")
        changes = registry.poll()
        self.assertEqual(len(changes), 1)
        self.assertEqual(changes[0].kind, "modified")
        # Detach unbinds.
        engine.set_mode(self.py_file, self.tree(), self.user_id(), MODE_NONE)
        self.assertEqual(len(registry.bindings()), 0)

    def test_bind_existing_records_without_write(self):
        registry = FileSystemRegistry(self.root, self.root / ".state" / "b2.json")
        before = self.py_file.read_text(encoding="utf-8")
        registry.bind_existing("blk-1", str(self.py_file), before)
        self.assertEqual(self.py_file.read_text(encoding="utf-8"), before)
        self.assertEqual(registry.poll(), [])

    def test_external_file_attach_uses_absolute_path(self):
        with tempfile.TemporaryDirectory() as outside:
            external = Path(outside) / "linked.py"
            external.write_text("def ext():\n\tpass\n", encoding="utf-8")
            result = self.engine.cycle(external, self.tree(), self.user_id())
            self.assertTrue(result.ok, result.message)
            display = self.engine.display_path(external)
            self.assertTrue(Path(display).is_absolute())
            tree = self.tree()
            block = next(b for b in tree["blocks"] if b["name"] == display)
            self.assertIn("def ext()", self.backend.text()[block["bodyStart"]:block["bodyEnd"]])
            self.assertEqual(self.engine.external_paths(), [display])
            # Cycle to signature and none: byte-exact restore.
            base = SAMPLE
            self.engine.cycle(external, self.tree(), self.user_id())
            self.engine.cycle(external, self.tree(), self.user_id())
            self.assertEqual(self.backend.text(), base)


class StoreUnit(unittest.TestCase):
    def test_atomic_persist_and_reload(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "a.json"
            store = AttachmentStore(path)
            store.put(Attachment(path="x.py", message_id="m:user:0", mode=MODE_FULL, anchor=7))
            store2 = AttachmentStore(path)
            record = store2.get("x.py", "m:user:0")
            self.assertIsNotNone(record)
            self.assertEqual(record.anchor, 7)

    def test_corrupt_state_starts_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "a.json"
            path.write_text("{nope", encoding="utf-8")
            store = AttachmentStore(path)
            self.assertEqual(store.all(), [])


if __name__ == "__main__":
    unittest.main()
