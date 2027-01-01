"""KV highlight controller: tag ranges, panel gating, and Tk index handling.

Tk needs a display, so these tests drive the controller against a stub Text
widget that emulates Tk's index arithmetic -- including the ``LINE.COLUMN``
clamping that makes a bare ``"1.{offset}"`` index wrong for multi-line text.
"""

from __future__ import annotations

import pytest

from gui.kv_highlight import KvHighlight
from src.chat_document import MessageBackend
from src.chatml_parser import END, START


class StubText:
    """Minimal stand-in for ``tk.Text`` that resolves indices like Tk does."""

    def __init__(self, text: str = ""):
        self._text = text
        self.tags: dict[str, list[tuple[int, int]]] = {}
        self.configured: dict[str, dict] = {}
        self.raised: list[str] = []
        self.exists = True

    # -- widget surface used by the controller ---------------------------

    def winfo_exists(self) -> bool:
        return self.exists

    def tag_configure(self, name: str, **options) -> None:
        self.configured[name] = options

    def tag_raise(self, name: str) -> None:
        self.raised.append(name)

    def tag_remove(self, name: str, start: str, end: str) -> None:
        self.tags.pop(name, None)

    def tag_add(self, name: str, start: str, end: str) -> None:
        self.tags.setdefault(name, []).append((self._resolve(start), self._resolve(end)))

    # -- Tk index resolution ---------------------------------------------

    def _resolve(self, index: str) -> int:
        """Resolve a Tk index string to a flat character offset.

        Supports the two forms the controller uses plus the naive
        ``"1.{column}"`` form, so a regression back to it would be caught.
        """
        index = index.strip()
        if index == "end":
            return len(self._text) + 1
        if index == "end-1c":
            return len(self._text)
        if index.startswith("1.0 + ") and index.endswith(" chars"):
            return min(int(index[6:-6]), len(self._text))
        line_text, _, column_text = index.partition(".")
        line, column = int(line_text), int(column_text)
        lines = self._text.split("\n")
        offset = sum(len(item) + 1 for item in lines[: line - 1])
        # Tk clamps a column past the end of its line -- the trap.
        return offset + min(column, len(lines[line - 1]) if line - 1 < len(lines) else 0)

    def tagged_text(self, name: str) -> str:
        spans = self.tags.get(name, [])
        return "".join(self._text[start:end] for start, end in spans)


class StubVar:
    def __init__(self, value: str = ""):
        self.value = value

    def set(self, value: str) -> None:
        self.value = value

    def get(self) -> str:
        return self.value


class StubApp:
    """The slice of SingleTextApp that KvHighlight touches."""

    def __init__(self, text: str):
        self.backend = MessageBackend()
        self.backend.reset(text)
        self.source_text = StubText(self.backend.text())
        self.kv_status_var = StubVar()
        self.save_var = StubVar()
        self.visible_panels = {"source", "messages", "blocks"}

    def sync_widget(self) -> None:
        self.source_text._text = self.backend.text()


def _sample() -> str:
    return f"{START}user\nfirst line\nsecond line\n{END}\n"


def _make() -> tuple[StubApp, KvHighlight]:
    app = StubApp(_sample())
    return app, KvHighlight(app)


# ── the Tk index trap ───────────────────────────────────────────────────


def test_stub_reproduces_the_tk_column_clamp():
    """Guards the stub itself: a bare "1.N" index really does clamp."""
    widget = StubText("line one\nline two\nline three")

    assert widget._resolve("1.20") == 8          # clamped to end of line 1
    assert widget._resolve("1.0 + 20 chars") == 20  # correct flat offset


def test_highlight_uses_flat_offsets_across_lines():
    app, kv = _make()
    kv._kv_mark_inferred()

    # Whole document green: the span must reach past the first line.
    green = app.source_text.tags["kv_valid"][0]
    assert green == (0, len(app.backend.text()))
    assert "second line" in app.source_text.tagged_text("kv_valid")


# ── lifecycle ───────────────────────────────────────────────────────────


def test_nothing_is_tagged_before_inference():
    app, kv = _make()

    kv._render_kv_highlight()

    assert app.source_text.tags == {}
    assert app.kv_status_var.get() == ""


def test_marking_paints_everything_green():
    app, kv = _make()

    kv._kv_mark_inferred()

    assert app.source_text.tagged_text("kv_valid") == app.backend.text()
    assert "kv_invalid" not in app.source_text.tags
    assert "100%" in app.kv_status_var.get()
    assert "marked cached" in app.save_var.get()


def test_tags_are_configured_with_distinct_colours():
    app, kv = _make()

    kv._kv_mark_inferred()

    assert app.source_text.configured["kv_valid"]["background"]
    assert (app.source_text.configured["kv_valid"]["background"]
            != app.source_text.configured["kv_invalid"]["background"])
    # Selection has to stay visible on top of either tint.
    assert "sel" in app.source_text.raised


def test_editing_splits_green_and_pink():
    app, kv = _make()
    kv._kv_mark_inferred()

    first = app.backend.messages[0].id
    app.backend.edit_message_content(first, 0, 5, "FIRST")
    app.sync_widget()
    kv._render_kv_highlight()

    green = app.source_text.tagged_text("kv_valid")
    pink = app.source_text.tagged_text("kv_invalid")

    assert green + pink == app.backend.text()
    assert "FIRST" in pink
    assert green.endswith("\n")  # boundary snapped to a line start
    assert "100%" not in app.kv_status_var.get()


def test_undo_restores_full_green():
    app, kv = _make()
    kv._kv_mark_inferred()
    original = app.backend.text()

    first = app.backend.messages[0].id
    app.backend.edit_message_content(first, 0, 5, "FIRST")
    app.sync_widget()
    kv._render_kv_highlight()
    assert "kv_invalid" in app.source_text.tags

    app.backend.edit_message_content(first, 0, 5, "first")
    app.sync_widget()
    kv._render_kv_highlight()

    assert app.backend.text() == original
    assert app.source_text.tagged_text("kv_valid") == original
    assert "kv_invalid" not in app.source_text.tags


def test_appending_keeps_the_prompt_green():
    app, kv = _make()
    kv._kv_mark_inferred()
    cached = app.backend.text()

    app.backend.document.append_message("assistant", "a reply")
    app.sync_widget()
    kv._render_kv_highlight()

    assert app.source_text.tagged_text("kv_valid") == cached
    assert app.source_text.tagged_text("kv_invalid") == app.backend.text()[len(cached):]


def test_hidden_source_panel_is_not_painted():
    app, kv = _make()
    kv._kv_mark_inferred()

    app.visible_panels = {"messages"}
    kv._render_kv_highlight()

    assert app.source_text.tags == {}
    assert app.kv_status_var.get() == ""

    app.visible_panels = {"source"}
    kv._render_kv_highlight()
    assert "kv_valid" in app.source_text.tags


def test_clear_removes_all_tags():
    app, kv = _make()
    kv._kv_mark_inferred()

    kv._kv_clear()

    assert app.source_text.tags == {}
    assert app.kv_status_var.get() == ""
    assert not kv.tracker.active


def test_destroyed_widget_is_tolerated():
    app, kv = _make()
    kv._kv_mark_inferred()
    app.source_text.exists = False

    kv._render_kv_highlight()  # must not raise


def test_edit_at_position_zero_leaves_no_green():
    app, kv = _make()
    kv._kv_mark_inferred()

    app.backend.apply_edit({"start": 0, "end": 0, "inserted": "X"})
    app.sync_widget()
    kv._render_kv_highlight()

    assert "kv_valid" not in app.source_text.tags
    assert app.source_text.tagged_text("kv_invalid") == app.backend.text()
