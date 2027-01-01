import pytest
from src.piece_table import PieceTable
from src.position_shift_index import PositionShiftIndex


class TestPieceTable:
    def test_basic_round_trip(self):
        pt = PieceTable("Hello world")
        assert pt.to_string() == "Hello world"
        assert len(pt) == 11

    def test_slice(self):
        pt = PieceTable("Hello world")
        assert pt.slice(0, 5) == "Hello"
        assert pt.slice(6, 11) == "world"
        assert pt.slice(0, 11) == "Hello world"

    def test_replace(self):
        pt = PieceTable("Hello world")
        pt.replace(6, 11, "rust")
        assert pt.to_string() == "Hello rust"
        assert len(pt) == 10

    def test_insert_at_start(self):
        pt = PieceTable("Hello world")
        pt.replace(0, 0, "Oh! ")
        assert pt.to_string() == "Oh! Hello world"

    def test_delete_in_middle(self):
        pt = PieceTable("Oh! Hello rust")
        pt.replace(4, 10, "")
        assert pt.to_string() == "Oh! rust"

    def test_empty_replace(self):
        pt = PieceTable("Hello")
        pt.replace(5, 5, " world")
        assert pt.to_string() == "Hello world"

    def test_empty_text(self):
        pt = PieceTable("")
        assert pt.to_string() == ""
        assert len(pt) == 0
        pt.replace(0, 0, "hi")
        assert pt.to_string() == "hi"

    def test_clamp_indices(self):
        pt = PieceTable("Hello")
        pt.replace(100, 200, "!")
        assert pt.to_string() == "Hello!"

    def test_sequential_edits(self):
        pt = PieceTable("Alpha\n```\ncode A\n```\n")
        assert pt.to_string() == "Alpha\n```\ncode A\n```\n"
        pt.replace(16, 16, "X")
        assert pt.to_string() == "Alpha\n```\ncode AX\n```\n"


class TestPositionShiftIndex:
    def test_empty(self):
        ps = PositionShiftIndex()
        assert ps.at(0) == 0

    def test_single_shift(self):
        ps = PositionShiftIndex()
        ps.reset(5)
        assert ps.at(0) == 0
        assert ps.at(4) == 0
        ps.add_suffix(2, 10)
        assert ps.at(0) == 0
        assert ps.at(1) == 0
        assert ps.at(2) == 10
        assert ps.at(3) == 10
        assert ps.at(4) == 10

    def test_multiple_shifts(self):
        ps = PositionShiftIndex()
        ps.reset(5)
        ps.add_suffix(2, 10)
        ps.add_suffix(3, -3)
        assert ps.at(0) == 0
        assert ps.at(1) == 0
        assert ps.at(2) == 10
        assert ps.at(3) == 7
        assert ps.at(4) == 7
