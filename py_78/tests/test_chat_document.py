from __future__ import annotations

from src.chat_document import ChatDocument, MessageBackend
from src.chatml_parser import END, START
from src.projection_manager import ProjectionManager


def sample() -> str:
    return (
        f"{START}system\n"
        "Intro\n\n"
        "main.py\n"
        "```python\n"
        "print('a')\n"
        "```\n"
        f"{END}\n"
        f"{START}user\n"
        "Run it\n"
        f"{END}\n"
    )


def test_message_document_is_authority_and_chatml_is_view():
    doc = ChatDocument.from_chatml(sample())
    assert [m.role for m in doc.messages] == ["system", "user"]
    first_id = doc.messages[0].id

    doc.edit_message_content(first_id, 0, 0, "FAST ")

    assert doc.messages[0].content.startswith("FAST Intro")
    assert "FAST Intro" in doc.to_chatml()
    assert doc.tree()["messages"][0]["id"] == first_id


def test_message_edits_do_not_parse_tree_until_requested():
    doc = ChatDocument.from_chatml(sample())
    doc.tree()
    parses = doc.stats["tree_parses"]
    first_id = doc.messages[0].id

    for _ in range(25):
        doc.edit_message_content(first_id, 0, 0, "x")

    assert doc.stats["message_edits"] == 25
    assert doc.stats["tree_parses"] == parses
    doc.tree()
    assert doc.stats["tree_parses"] == parses + 1


def test_block_body_edits_reuse_cached_block_ranges():
    backend = MessageBackend()
    backend.reset(sample())
    tree = backend.tree()
    block_id = tree["blocks"][0]["id"]
    parses = backend.document.stats["tree_parses"]

    backend.edit_block_body(block_id, 0, 0, "# ")
    backend.edit_block_body(block_id, 2, 2, "edited\n")

    assert "# edited\nprint('a')" in backend.messages[0].content
    assert backend.document.stats["tree_parses"] == parses


def test_role_move_delete_keep_message_ids_and_source_truth():
    backend = MessageBackend()
    backend.reset(sample())
    first_id, second_id = [m.id for m in backend.messages]

    backend.set_message_role(first_id, "assistant")
    backend.move_message(first_id, +1)

    assert [m.id for m in backend.messages] == [second_id, first_id]
    assert backend.tree()["messages"][1]["role"] == "assistant"

    backend.delete_message(second_id)
    assert [m.id for m in backend.messages] == [first_id]
    assert "Run it" not in backend.text()


def test_projection_manager_operates_on_message_backend_blocks():
    backend = MessageBackend()
    backend.reset(sample())
    manager = ProjectionManager(backend, working_root=".")
    block_id = backend.scan()[0].id

    manager.apply(block_id, "stats")
    assert "characters" in backend.text().lower()

    manager.restore(block_id)
    assert "print('a')" in backend.text()


def test_text_between_messages_is_preserved():
    """Text outside message spans must survive a round trip.

    MessageBackend used to drop it, while PieceBackend and SlotBackend kept
    it, so the three backends disagreed about the document.
    """
    doc = (
        f"PROLOGUE\n"
        f"{START}user\na\n{END}\n"
        "\nBETWEEN THE TURNS\n\n"
        f"{START}assistant\nb\n{END}\n"
        "TRAILING\n"
    )
    assert ChatDocument.from_chatml(doc).to_chatml() == doc


def test_append_past_last_message_is_not_discarded():
    doc = f"{START}user\nhi\n{END}\n"
    backend = MessageBackend()
    backend.reset(doc)

    backend.apply_edit({"start": len(doc), "end": len(doc), "inserted": "appended\n"})

    assert "appended" in backend.text()
    assert backend.text() == doc + "appended\n"


def test_gap_survives_message_mutation():
    doc = f"{START}user\na\n{END}\nGAP\n{START}user\nb\n{END}\n"
    backend = MessageBackend()
    backend.reset(doc)
    first = backend.messages[0].id

    backend.edit_message_content(first, 0, 1, "z")

    assert "GAP" in backend.text()
