import unittest

from src.file_blocks import (
    build_chunk,
    chunk_span,
    display_path_for,
    fence_for,
    file_ext,
    insertion_for,
    lang_for_ext,
    snap_outside_blocks,
)
from src.chatml_parser import parse, START, END


def doc(*messages: str) -> str:
    parts = []
    for role, body in messages:
        parts.append(f"{START}{role}\n{body}\n{END}\n")
    return "".join(parts)


class FileBlockHelpers(unittest.TestCase):
    def test_file_ext(self):
        self.assertEqual(file_ext("a/b/x.PY"), "py")
        self.assertEqual(file_ext("Makefile"), "makefile")
        self.assertEqual(file_ext("archive.tar.gz"), "gz")

    def test_lang_for_ext(self):
        self.assertEqual(lang_for_ext("py"), "py")
        self.assertEqual(lang_for_ext("unknownext"), "")

    def test_fence_grows_past_backtick_runs(self):
        self.assertEqual(fence_for("plain"), "```")
        self.assertEqual(fence_for("uses ``` inside"), "````")
        self.assertEqual(fence_for("````"), "`````")

    def test_display_path_relative_and_external(self):
        self.assertEqual(display_path_for("/root/w/src/a.py", "/root/w"), "src/a.py")
        self.assertEqual(display_path_for("/elsewhere/b.py", "/root/w"), "/elsewhere/b.py")

    def test_build_chunk_parses_back_with_name(self):
        chunk = build_chunk("src/a.py", "print(1)", "py")
        text = doc(("user", "hello\n\n" + chunk))
        tree = parse(text)
        blocks = tree["blocks"]
        self.assertEqual(len(blocks), 1)
        self.assertEqual(blocks[0]["name"], "src/a.py")
        body = text[blocks[0]["bodyStart"]:blocks[0]["bodyEnd"]]
        self.assertEqual(body, "print(1)")


class ChunkSpanRoundTrip(unittest.TestCase):
    def _roundtrip(self, before_body: str, after_body: str = ""):
        """Insert a chunk into a message, then delete via chunk_span: byte-exact."""
        chunk = build_chunk("src/a.py", "print(1)", "py")
        base = doc(("user", before_body.rstrip("\n") or "hello"))
        tree = parse(base)
        message = tree["messages"][0]
        position = message["bodyEnd"]
        position, inserted, padded = insertion_for(base, position, chunk)
        text = base[:position] + inserted + base[position:]
        tree2 = parse(text)
        block = next(b for b in tree2["blocks"] if b["name"] == "src/a.py")
        span = chunk_span(text, block)
        start = span.start
        if padded and text[start - 1] == "\n" and text[start - 2] == "\n":
            start -= 1
        restored = text[:start] + text[span.end:]
        self.assertEqual(restored, base)
        return position

    def test_insert_delete_after_plain_text(self):
        self._roundtrip("hello")

    def test_insert_delete_after_trailing_blank_line(self):
        self._roundtrip("hello\n")

    def test_insert_delete_in_empty_message(self):
        chunk = build_chunk("x.txt", "data", "")
        base = doc(("user", ""))
        tree = parse(base)
        message = tree["messages"][0]
        position, inserted, padded = insertion_for(base, message["bodyEnd"], chunk)
        self.assertFalse(padded)  # empty body needs no separator
        text = base[:position] + inserted + base[position:]
        tree2 = parse(text)
        block = next(b for b in tree2["blocks"] if b["name"] == "x.txt")
        span = chunk_span(text, block)
        self.assertEqual(text[:span.start] + text[span.end:], base)

    def test_snap_outside_blocks(self):
        chunk = build_chunk("a.py", "print(1)", "py")
        text = doc(("user", "top\n\n" + chunk + "\n\nbottom"))
        tree = parse(text)
        message = tree["messages"][0]
        block = tree["blocks"][0]
        inside = (block["bodyStart"] + block["bodyEnd"]) // 2
        snapped = snap_outside_blocks(inside, message, tree["blocks"], text)
        span = chunk_span(text, block)
        self.assertEqual(snapped, span.end)
        # A position outside any block is unchanged (except clamping).
        self.assertEqual(
            snap_outside_blocks(message["bodyStart"], message, tree["blocks"], text),
            message["bodyStart"],
        )


if __name__ == "__main__":
    unittest.main()


def test_message_ids_survive_role_change_and_reorder():
    """Roles/order are UI metadata; links must stay attached to their body."""
    first = f"{START}system\nalpha\n{END}\n{START}user\nbeta\n{END}\n"
    tree = parse(first)
    alpha_id, beta_id = [message["id"] for message in tree["messages"]]

    renamed = first.replace("system", "assistant", 1)
    tree = parse(renamed, tree)
    assert [message["id"] for message in tree["messages"]] == [alpha_id, beta_id]

    reordered = f"{START}user\nbeta\n{END}\n{START}assistant\nalpha\n{END}\n"
    tree = parse(reordered, tree)
    assert [message["id"] for message in tree["messages"]] == [beta_id, alpha_id]
