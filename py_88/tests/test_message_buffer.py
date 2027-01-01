from __future__ import annotations

from src.chat_document import ChatDocument, MessageBackend
from src.message_buffer import MessageBuffer
from src.chatml_parser import END, START


def test_message_buffer_matches_string_splices():
    buffer = MessageBuffer("hello")
    expected = "hello"
    operations = [
        (5, 0, " world"),
        (0, 0, "😀 "),
        (3, 2, "中"),
        (len("😀 中 world"), 0, "!"),
    ]
    for start, delete_count, inserted in operations:
        buffer.splice(start, delete_count, inserted)
        expected = expected[:start] + inserted + expected[start + delete_count :]
        assert str(buffer) == expected


def test_message_edits_do_not_materialize_or_reparse_until_view_requested():
    body = "x" * 50_000
    backend = MessageBackend()
    backend.reset(f"{START}assistant\n{body}\n{END}\n")
    message = backend.messages[0]
    assert message.content_len == len(body) + 1
    parses = backend.document.stats["tree_parses"]
    for _ in range(1_000):
        backend.edit_message_content(message.id, message.content_len, message.content_len, "x")
    assert backend.document.stats["tree_parses"] == parses
    assert message.content_len == len(body) + 1_000 + 1
    assert backend.text().endswith("x\n" + END + "\n")


def test_source_absolute_body_edit_uses_warm_message_range():
    text = f"{START}user\nhello\n{END}\n"
    document = ChatDocument.from_chatml(text)
    start = document.tree()["messages"][0]["bodyStart"]
    end = document.tree()["messages"][0]["bodyEnd"]
    parses = document.stats["tree_parses"]
    document.apply_chatml_edit(end, end, "!")
    assert document.to_chatml() == f"{START}user\nhello\n!\n{END}\n"
    assert document.stats["tree_parses"] == parses
    assert start < end
