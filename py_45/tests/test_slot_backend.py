import pytest
from src.slot_backend import SlotBackend
from src.piece_backend import PieceBackend


DOC = "\n".join([
    "Overview",
    "",
    "Alpha", "```", "code A", "```", "",
    "Beta", "```", "code B", "```", "",
]) + "\n"


class TestSlotBackendBasics:
    def test_reset_and_text(self):
        b = SlotBackend()
        b.reset(DOC)
        assert b.text() == DOC

    def test_scan_two_blocks(self):
        b = SlotBackend()
        b.reset(DOC)
        blocks = b.scan()
        assert len(blocks) == 2

    def test_block_offsets(self):
        b = SlotBackend()
        b.reset(DOC)
        blocks = b.scan()
        a, bb = blocks
        assert a.name == "Alpha"
        assert bb.name == "Beta"
        assert a.body_start < a.body_end
        assert bb.body_start < bb.body_end
        assert b.text()[a.body_start:a.body_end] == "code A"
        assert b.text()[bb.body_start:bb.body_end] == "code B"


class TestLiveKeystrokeSync:
    def test_slot_append(self):
        b = SlotBackend()
        b.reset(DOC)
        blk = b.scan()[0]
        for ch in ["X", "Y", "Z"]:
            b.apply_edit({"start": blk.body_end, "end": blk.body_end, "inserted": ch})
            b.pump.drain()
            blk = b.scan()[0]
        assert b.text()[b.scan()[0].body_start:b.scan()[0].body_end] == "code AXYZ"


class TestDeleteKeySync:
    def test_delete_equal_adjacent(self):
        b = SlotBackend()
        b.reset(DOC)
        blk = b.scan()[0]
        b.apply_edit({"start": blk.body_start + 1, "end": blk.body_start + 2, "inserted": ""})
        b.pump.drain()
        assert b.text()[b.scan()[0].body_start:b.scan()[0].body_end] == "cde A"


class TestBlockNameSync:
    def test_rename_block_name(self):
        b = SlotBackend()
        b.reset(DOC)
        idx = b.text().index("Alpha")
        b.apply_edit({"start": idx, "end": idx + 5, "inserted": "Gamma"})
        b.pump.drain()
        assert b.text() == DOC.replace("Alpha", "Gamma")
        assert b.scan()[0].name == "Gamma"

    def test_shorten_lengthen_name(self):
        b = SlotBackend()
        b.reset(DOC)
        idx = b.text().index("Alpha")
        b.apply_edit({"start": idx, "end": idx + 5, "inserted": "Z"})
        b.pump.drain()
        assert b.scan()[0].name == "Z"
        idx = b.text().index("Z\n")
        b.apply_edit({"start": idx, "end": idx + 1, "inserted": "Zebra"})
        b.pump.drain()
        assert b.scan()[0].name == "Zebra"
        blk = b.scan()[0]
        b.apply_edit({"start": blk.body_start, "end": blk.body_start, "inserted": "X"})
        b.pump.drain()
        assert b.text()[b.scan()[0].body_start:b.scan()[0].body_end] == "Xcode A"


class TestSlotScanEdgeCases:
    def test_empty_closed_unnamed_block_offsets(self):
        b = SlotBackend()
        b.reset("```\n```")
        block = b.scan()[0]
        assert (block.open_start, block.body_start, block.body_end) == (0, 4, 4)
        assert b.text()[block.body_start:block.body_end] == ""

    def test_whitespace_only_body_uses_content_segment(self):
        b = SlotBackend()
        b.reset("```\n   \n```")
        block = b.scan()[0]
        assert (block.open_start, block.body_start, block.body_end) == (0, 4, 7)
        assert b.text()[block.body_start:block.body_end] == "   "

    def test_empty_unclosed_fence_at_eof_does_not_point_past_document(self):
        b = SlotBackend()
        b.reset("```")
        block = b.scan()[0]
        assert (block.open_start, block.body_start, block.body_end) == (0, 3, 3)
        assert block.body_end <= len(b.text())


class TestUnnamedBlock:
    def test_unnamed_to_named(self):
        b = SlotBackend()
        b.reset(DOC)
        idx = b.text().index("Alpha")
        b.apply_edit({"start": idx, "end": idx + 6, "inserted": ""})
        b.pump.drain()
        assert b.scan()[0].unnamed is True
        fence = b.text().index("```")
        b.apply_edit({"start": fence, "end": fence, "inserted": "Gamma\n"})
        b.pump.drain()
        assert b.scan()[0].name == "Gamma"


class TestBoundaryEdits:
    def test_delete_last_char_of_name(self):
        b = SlotBackend()
        b.reset(DOC)
        b.apply_edit({"start": 14, "end": 15, "inserted": ""})
        b.pump.drain()
        assert b.scan()[0].name == "Alph"

    def test_delete_newline_before_name(self):
        b = SlotBackend()
        b.reset(DOC)
        b.apply_edit({"start": 9, "end": 10, "inserted": ""})
        b.pump.drain()
        assert b.scan()[0].name == "Alpha"


class TestBackendParity:
    def test_mixed_sequence(self):
        doc = DOC
        sb = SlotBackend()
        sb.reset(doc)
        pb = PieceBackend()
        pb.reset(doc)

        for backend in [sb, pb]:
            b = backend.scan()[0]
            backend.apply_edit({"start": b.body_start, "end": b.body_start, "inserted": "XY"})
            if hasattr(backend, "pump"):
                backend.pump.drain()
            b = backend.scan()[0]
            backend.apply_edit({"start": b.body_start, "end": b.body_start + 1, "inserted": ""})
            if hasattr(backend, "pump"):
                backend.pump.drain()
            i = backend.text().index("Alpha")
            backend.apply_edit({"start": i, "end": i + 5, "inserted": "Zeta"})
            if hasattr(backend, "pump"):
                backend.pump.drain()
            i = backend.text().index("Zeta")
            backend.apply_edit({"start": i + 3, "end": i + 4, "inserted": ""})
            if hasattr(backend, "pump"):
                backend.pump.drain()

        slot_names = " ".join(s.name + "=" + sb.text()[s.body_start:s.body_end] for s in sb.scan())
        piece_names = " ".join(s.name + "=" + pb.text()[s.body_start:s.body_end] for s in pb.scan())
        assert slot_names == piece_names
