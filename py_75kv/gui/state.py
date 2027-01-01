"""Typed containers for SingleTextApp state."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Dict, List, Optional, Set


@dataclass
class EditState:
    before: Dict[Any, Dict[str, Any]] = field(default_factory=dict)
    known: Dict[Any, str] = field(default_factory=dict)
    patches: int = 0
    projection_after: Optional[str] = None
    status_after: Optional[str] = None
    save_after: Optional[str] = None
    updating: bool = False


@dataclass
class PanelState:
    visible: Set[str] = field(default_factory=lambda: {"explorer", "source", "messages", "blocks"})
    buttons: Dict[str, Any] = field(default_factory=dict)
    panes: Dict[str, Any] = field(default_factory=dict)
    block_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    message_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    image_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    audio_views: Dict[str, Dict[str, Any]] = field(default_factory=dict)
    audio_players: Dict[str, Any] = field(default_factory=dict)
    long_press_after: Optional[str] = None
    pressed_panel: Optional[str] = None
    pane_order: List[str] = field(default_factory=lambda: ["explorer", "source", "messages", "blocks"])
    sash_fractions: Dict[str, float] = field(default_factory=lambda: {"explorer": 0.16, "source": 0.32, "messages": 0.27})


@dataclass
class MediaState:
    image_modes: Dict[str, str] = field(default_factory=dict)
    remote_fetches: Set[str] = field(default_factory=set)
    remote_errors: Dict[str, str] = field(default_factory=dict)
    completed_audio: Set[str] = field(default_factory=set)
    previous_audio_ids: List[str] = field(default_factory=list)
    previous_file_ids: List[str] = field(default_factory=list)
    previous_image_ids: List[str] = field(default_factory=list)
    previous_block_ids: List[str] = field(default_factory=list)
    previous_message_ids: List[str] = field(default_factory=list)
    originals: Any = None
