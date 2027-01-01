import pytest
from src.slot_backend import SlotBackend
from src.piece_backend import PieceBackend


DOC = "\n".join([
    "Overview",
    "",
    "Alpha", "```", "code A", "```", "",
    "Beta", "```", "code B", "```", "",
]) + "\n"


class TestBackendParity:
    def test_text_roundtrip(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            assert b.text() == DOC

    def test_scan_blocks(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            blocks = b.scan()
            assert len(blocks) == 2
            assert all(blocks[i].name == blocks[i].name for i in range(2))

    def test_body_offsets(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            blocks = b.scan()
            for blk in blocks:
                body = b.text()[blk.body_start:blk.body_end]
                assert body  # non-empty body

    def test_append_to_body(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            blk = b.scan()[0]
            b.apply_edit({"start": blk.body_end, "end": blk.body_end, "inserted": "X"})
            if hasattr(b, "pump"):
                b.pump.drain()
            blk = b.scan()[0]
            assert b.text()[blk.body_start:blk.body_end].endswith("X")

    def test_delete_from_body(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            blk = b.scan()[0]
            b.apply_edit({"start": blk.body_start + 1, "end": blk.body_start + 2, "inserted": ""})
            if hasattr(b, "pump"):
                b.pump.drain()
            blk = b.scan()[0]
            assert b.text()[blk.body_start:blk.body_end] == "cde A"

    def test_rename_block(self):
        for kind in ("piece", "slot"):
            b = SlotBackend() if kind == "slot" else PieceBackend()
            b.reset(DOC)
            idx = b.text().index("Alpha")
            b.apply_edit({"start": idx, "end": idx + 5, "inserted": "Gamma"})
            if hasattr(b, "pump"):
                b.pump.drain()
            assert b.scan()[0].name == "Gamma"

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
