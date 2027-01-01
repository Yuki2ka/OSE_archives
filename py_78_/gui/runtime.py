"""Slim shared Tk runtime exports."""

from __future__ import annotations

import tkinter as tk
from tkinter import ttk

from src.chat_document import MessageBackend
from src.piece_backend import PieceBackend
from src.slot_backend import SlotBackend
from src.chatml_parser import START, END
from .utils import SAMPLE

BACKENDS = {"message": MessageBackend, "piece": PieceBackend, "slot": SlotBackend}

__all__ = ["tk", "ttk", "START", "END", "SAMPLE", "BACKENDS"]
