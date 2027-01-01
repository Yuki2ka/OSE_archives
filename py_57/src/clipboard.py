"""Best-effort preservation of copied text when the Tk process exits on Windows."""

from __future__ import annotations

import ctypes
import sys
import time
from typing import Any


def preserve_windows_unicode_clipboard(text: str) -> bool:
    """Transfer text clipboard ownership from Tk to the Windows clipboard.

    Tk normally uses the native clipboard correctly, but on some Windows/Tk
    combinations a text selection owned by the closing interpreter disappears
    when the root window is destroyed.  ``SetClipboardData`` transfers a global
    memory handle to Windows, so it survives process exit.  Non-Windows hosts
    are intentionally left unchanged.
    """
    if sys.platform != "win32" or not text:
        return False

    user32 = ctypes.windll.user32
    kernel32 = ctypes.windll.kernel32
    user32.OpenClipboard.argtypes = [ctypes.c_void_p]
    user32.OpenClipboard.restype = ctypes.c_int
    user32.EmptyClipboard.argtypes = []
    user32.EmptyClipboard.restype = ctypes.c_int
    user32.SetClipboardData.argtypes = [ctypes.c_uint, ctypes.c_void_p]
    user32.SetClipboardData.restype = ctypes.c_void_p
    user32.CloseClipboard.argtypes = []
    kernel32.GlobalAlloc.argtypes = [ctypes.c_uint, ctypes.c_size_t]
    kernel32.GlobalAlloc.restype = ctypes.c_void_p
    kernel32.GlobalLock.argtypes = [ctypes.c_void_p]
    kernel32.GlobalLock.restype = ctypes.c_void_p
    kernel32.GlobalUnlock.argtypes = [ctypes.c_void_p]
    kernel32.GlobalFree.argtypes = [ctypes.c_void_p]

    # Clipboard can be momentarily locked by a paste target or shell process.
    for _ in range(5):
        if user32.OpenClipboard(None):
            break
        time.sleep(0.02)
    else:
        return False

    handle = None
    try:
        payload = (text + "\0").encode("utf-16-le")
        handle = kernel32.GlobalAlloc(0x0002, len(payload))  # GMEM_MOVEABLE
        if not handle:
            return False
        pointer = kernel32.GlobalLock(handle)
        if not pointer:
            return False
        try:
            ctypes.memmove(pointer, payload, len(payload))
        finally:
            kernel32.GlobalUnlock(handle)
        if not user32.EmptyClipboard():
            return False
        if not user32.SetClipboardData(13, handle):  # CF_UNICODETEXT
            return False
        # Windows owns the handle after SetClipboardData succeeds.
        handle = None
        return True
    finally:
        if handle:
            kernel32.GlobalFree(handle)
        user32.CloseClipboard()


def text_from_tk_clipboard(root: Any) -> str | None:
    """Return text only; never coerce clipboard image/file formats to text."""
    try:
        value = root.clipboard_get()
    except Exception:
        return None
    return value if isinstance(value, str) else None
