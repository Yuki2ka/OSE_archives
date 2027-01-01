from src.audio_reference_parser import find_audio_references
from src.chatml_parser import START, END, parse


def test_audio_parser_requires_known_extension_and_keeps_message_owner():
    document = "\n".join((START + "user", "/1111", "audio/track.mp3", "https://host/a.ogg?x=1", END))
    audios = find_audio_references(document, parse(document)["messages"])
    assert [item["source"] for item in audios] == ["audio/track.mp3", "https://host/a.ogg?x=1"]
    assert all(item["messageId"] for item in audios)
