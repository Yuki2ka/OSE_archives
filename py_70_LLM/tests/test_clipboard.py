from src.clipboard import preserve_windows_unicode_clipboard


def test_clipboard_preserver_is_a_safe_noop_for_empty_text():
    assert preserve_windows_unicode_clipboard("") is False
