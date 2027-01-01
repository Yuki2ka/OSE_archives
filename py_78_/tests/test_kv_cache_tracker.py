"""KV-cache tracker: pure logic, no GUI.

Mirrors js_70/src/test-kv-cache.mjs so the two ports stay comparable.
"""

from __future__ import annotations

from src.chat_document import MessageBackend
from src.chatml_parser import END, START
from src.kv_cache_tracker import KvCacheTracker, common_prefix_length, snap_to_line_start


def _naive_prefix(a: str, b: str) -> int:
    limit = min(len(a), len(b))
    index = 0
    while index < limit and a[index] == b[index]:
        index += 1
    return index


# ── common_prefix_length ────────────────────────────────────────────────


def test_common_prefix_basic_cases():
    assert common_prefix_length("abc", "abc") == 3
    assert common_prefix_length("", "") == 0
    assert common_prefix_length("abc", "") == 0
    assert common_prefix_length("abc", "xbc") == 0
    assert common_prefix_length("abcdef", "abcXef") == 3
    assert common_prefix_length("abcdef", "abc") == 3
    assert common_prefix_length("abc", "abcdef") == 3


def test_common_prefix_matches_naive_loop_under_fuzz():
    """The bisect must agree with a plain scan on every input."""
    import random

    random.seed(1234)
    for _ in range(2000):
        a = "".join(random.choice("ab\n") for _ in range(random.randint(0, 48)))
        b = "".join(random.choice("ab\n") for _ in range(random.randint(0, 48)))
        assert common_prefix_length(a, b) == _naive_prefix(a, b), (a, b)


def test_common_prefix_fast_path_agrees_on_large_input():
    big = "x" * 100_000
    assert common_prefix_length(big, big) == 100_000
    assert common_prefix_length(big, big[:-1] + "y") == 99_999


# ── snap_to_line_start ──────────────────────────────────────────────────


def test_snap_to_line_start():
    text = "line one\nline two\nline three"
    assert snap_to_line_start(text, 20) == 18
    assert snap_to_line_start(text, 0) == 0
    assert snap_to_line_start(text, 9) == 9
    assert snap_to_line_start(text, 999) == len(text)
    assert snap_to_line_start(text, -5) == 0


# ── lifecycle ───────────────────────────────────────────────────────────


def test_tracker_is_inactive_until_marked():
    tracker = KvCacheTracker()
    assert not tracker.active
    assert tracker.boundary("anything") is None

    tracker.mark_inferred("hello\nworld\n")
    assert tracker.active

    tracker.clear()
    assert not tracker.active
    assert tracker.boundary("hello\nworld\n") is None


# ── boundary ────────────────────────────────────────────────────────────


def test_unedited_document_is_fully_reusable():
    tracker = KvCacheTracker()
    doc = "alpha\nbeta\ngamma\n"
    tracker.mark_inferred(doc)

    view = tracker.boundary(doc)
    assert view.pink_start is None
    assert view.green_end == len(doc)
    assert view.dirty is False
    assert view.reusable == 1.0


def test_edit_snaps_the_boundary_back_to_the_line_start():
    tracker = KvCacheTracker()
    doc = "alpha\nbeta\ngamma\n"
    tracker.mark_inferred(doc)

    edited = "alpha\nbXta\ngamma\n"
    view = tracker.boundary(edited)

    assert view.dirty is True
    assert view.green_end == 6
    assert view.pink_start == 6
    assert edited[: view.green_end] == "alpha\n"


def test_edit_at_position_zero_leaves_no_green():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\nbeta\n")

    view = tracker.boundary("Xlpha\nbeta\n")

    assert view.green_end == 0
    assert view.dirty is True
    assert view.reusable == 0.0


def test_appending_is_not_a_cache_break():
    """The one edit a prefix KV cache fully survives, and the common case."""
    tracker = KvCacheTracker()
    doc = "alpha\nbeta\n"
    tracker.mark_inferred(doc)

    appended = doc + "gamma\ndelta\n"
    view = tracker.boundary(appended)

    assert view.dirty is False
    assert view.green_end == len(doc)
    assert view.pink_start == len(doc)
    assert appended[view.pink_start:] == "gamma\ndelta\n"
    assert 0.4 < view.reusable < 1.0


def test_undo_restores_full_green():
    """An edit counter would stay stuck pink; a snapshot recovers on its own."""
    tracker = KvCacheTracker()
    doc = "alpha\nbeta\ngamma\n"
    tracker.mark_inferred(doc)

    assert tracker.boundary("alpha\nbXta\ngamma\n").dirty is True

    restored = tracker.boundary(doc)
    assert restored.dirty is False
    assert restored.green_end == len(doc)
    assert restored.pink_start is None


def test_truncation_is_dirty():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\nbeta\ngamma\n")

    view = tracker.boundary("alpha\nbeta\n")

    assert view.dirty is True
    assert view.green_end == 11
    assert view.pink_start == 11


def test_empty_document_is_reusable_by_convention():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\nbeta\n")

    view = tracker.boundary("")

    assert view.green_end == 0
    assert view.reusable == 1.0


# ── structural ops bypass apply_edit ────────────────────────────────────


def _multi_turn_doc(count: int = 8) -> str:
    return "".join(
        f"{START}{'assistant' if index % 2 else 'user'}\nturn {index} body\n{END}\n"
        for index in range(count)
    )


def test_structural_operations_are_detected():
    """move/delete/role bypass apply_edit, so offset tracking would miss them."""
    doc = _multi_turn_doc()

    for label, mutate in [
        ("move", lambda b, ids: b.move_message(ids[4], +1)),
        ("delete", lambda b, ids: b.delete_message(ids[3])),
        ("role", lambda b, ids: b.set_message_role(ids[2], "system")),
    ]:
        backend = MessageBackend()
        backend.reset(doc)
        tracker = KvCacheTracker()
        tracker.mark_inferred(backend.text())
        assert tracker.boundary(backend.text()).dirty is False, label

        mutate(backend, [m.id for m in backend.messages])
        view = tracker.boundary(backend.text())

        assert view.dirty is True, label
        assert 0 < view.green_end < len(backend.text()), label


def test_appending_a_whole_message_stays_clean():
    backend = MessageBackend()
    backend.reset(f"{START}user\nhi\n{END}\n")
    tracker = KvCacheTracker()
    tracker.mark_inferred(backend.text())

    backend.document.append_message("assistant", "hello there")
    view = tracker.boundary(backend.text())

    assert view.dirty is False
    assert view.pink_start is not None


def test_streaming_a_reply_keeps_the_prompt_green():
    backend = MessageBackend()
    backend.reset(f"{START}user\nquestion\n{END}\n")
    tracker = KvCacheTracker()
    tracker.mark_inferred(backend.text())
    prompt_length = len(backend.text())

    assistant = backend.document.append_message("assistant", "")
    for chunk in ("Once ", "upon ", "a ", "time"):
        backend.document.append_to_message(assistant.id, chunk)
        view = tracker.boundary(backend.text())
        assert view.dirty is False
        assert view.green_end == prompt_length

    tracker.mark_inferred(backend.text())
    settled = tracker.boundary(backend.text())
    assert settled.pink_start is None
    assert settled.reusable == 1.0


# ── memoisation ─────────────────────────────────────────────────────────


def test_memo_returns_the_same_object_for_the_same_revision():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\nbeta\n")

    first = tracker.boundary("alpha\nbeta\n", 7)
    second = tracker.boundary("alpha\nbeta\n", 7)
    assert first is second

    third = tracker.boundary("alpha\nbXta\n", 8)
    assert third is not first
    assert third.dirty is True


def test_memo_does_not_serve_a_stale_answer_for_different_text():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\n")
    tracker.boundary("alpha\n", 1)

    # Same revision number, different text: must recompute.
    assert tracker.boundary("Xlpha\n", 1).dirty is True


def test_mark_inferred_invalidates_the_memo():
    tracker = KvCacheTracker()
    tracker.mark_inferred("alpha\n")
    assert tracker.boundary("beta\n").dirty is True

    tracker.mark_inferred("beta\n")
    assert tracker.boundary("beta\n").dirty is False
