from __future__ import annotations

from src.chatml_parser import END, START, parse
from src.path_reference_parser import find_file_references


def test_standalone_file_reference_is_reported_with_message_id():
    text = (
        f"{START}user\n"
        "Please inspect:\n"
        "src/app.py\n"
        "```python\n"
        "print('block path line is not duplicated as a link')\n"
        "```\n"
        "docs/readme.md\n"
        "music/song.mp3\n"
        f"{END}\n"
    )
    tree = parse(text)

    files = tree["files"]
    assert [item["source"] for item in files] == ["docs/readme.md"]
    assert files[0]["messageId"] == tree["messages"][0]["id"]


def test_markdown_non_media_link_is_reported_once():
    text = "See [config](config/settings.toml) and ![logo](assets/logo.png)"
    files = find_file_references(text)

    assert [item["source"] for item in files] == ["config/settings.toml"]
